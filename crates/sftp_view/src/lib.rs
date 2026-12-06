rust_i18n::i18n!("locales", fallback = "en");

mod context_menu_handler;
mod file_list_panel;

use context_menu_handler::ContextMenuHandler;
pub use file_list_panel::{
    DraggedFileItem, DraggedFileItems, FileItem, FileListPanel, FileListPanelEvent,
};

use gpui::{
    App, AsyncApp, Context, Entity, EventEmitter, ExternalPaths, FocusHandle, Focusable,
    FontWeight, IntoElement, ParentElement, Render, SharedString, Styled, WeakEntity, Window,
    actions, div, prelude::*, px,
};
use gpui_component::{
    ActiveTheme, Disableable, Icon, IconName, Sizable, Size, WindowExt,
    breadcrumb::{Breadcrumb, BreadcrumbItem},
    button::{Button, ButtonVariants},
    dialog::DialogButtonProps,
    h_flex,
    input::{Escape, Input, InputState},
    notification::Notification,
    progress::Progress,
    spinner::Spinner,
    tooltip::Tooltip,
    v_flex,
};
use one_core::RunningState;
use one_core::connection_restore::{ConnectionRestoreKind, ConnectionRestorePayload};
use one_core::connection_state::{ConnectionState, set_connection_active};
use one_core::gpui_tokio::Tokio;
use one_core::serde_json::Value as JsonValue;
use one_core::storage::models::StoredConnection;
use one_core::tab_container::{TabContent, TabContentEvent};
use rust_i18n::t;
use sftp::{
    RusshSftpClient, SftpClient, TransferCancelled, TransferProgress, is_safe_local_child_name,
};
use ssh::{ChannelEvent, SshChannel, SshConnectConfig, SshSessionManager};
use std::collections::VecDeque;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
#[cfg(windows)]
use std::os::windows::fs::MetadataExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime};
use tokio::sync::Mutex;

actions!(
    sftp_view,
    [
        ToggleFocus,
        RefreshFiles,
        Upload,
        Download,
        Delete,
        NewFolder,
        Rename
    ]
);

/// SftpView 发出的事件
#[derive(Clone, Debug)]
pub enum SftpViewEvent {
    /// 请求打开本地终端，带工作目录
    OpenLocalTerminal { working_dir: String },
    /// 请求打开 SSH 终端，携带连接信息
    OpenSshTerminal {
        connection: StoredConnection,
        working_dir: String,
    },
}

impl SharedProgress {
    /// 创建目录传输进度回调（含当前文件详情）。
    ///
    /// 消除 upload_dir/download_dir/delete_recursive 中重复的进度回调闭包。
    /// 注意：speed 字段在 delete_recursive 中也会被更新（原实现未更新，现统一处理）。
    pub fn dir_callback(self: &Arc<Self>) -> sftp::ProgressCallback {
        let progress = self.clone();
        Box::new(move |p: TransferProgress| {
            progress.scanning.store(false, Ordering::Relaxed);
            progress.transferred.store(p.transferred, Ordering::Relaxed);
            progress.total.store(p.total, Ordering::Relaxed);
            progress.speed.store(p.speed.to_bits(), Ordering::Relaxed);
            if let Some(file) = p.current_file {
                if let Ok(mut guard) = progress.current_file.write() {
                    *guard = Some(file);
                }
            }
            progress
                .current_file_transferred
                .store(p.current_file_transferred, Ordering::Relaxed);
            progress
                .current_file_total
                .store(p.current_file_total, Ordering::Relaxed);
        })
    }

    /// 创建单文件传输进度回调（不含当前文件详情）。
    ///
    /// 消除 upload/download 中重复的进度回调闭包。
    pub fn file_callback(self: &Arc<Self>) -> sftp::ProgressCallback {
        let progress = self.clone();
        Box::new(move |p: TransferProgress| {
            progress.scanning.store(false, Ordering::Relaxed);
            progress.transferred.store(p.transferred, Ordering::Relaxed);
            progress.total.store(p.total, Ordering::Relaxed);
            progress.speed.store(p.speed.to_bits(), Ordering::Relaxed);
        })
    }
}

#[derive(Clone, Copy, PartialEq)]
enum PanelSide {
    Local,
    Remote,
}

const MAX_CONCURRENT_TRANSFERS: usize = 2;
const BREADCRUMB_ITEM_MAX_WIDTH: f32 = 180.0;

struct TransferClientPool {
    config: SshConnectConfig,
    max_size: usize,
    total_created: usize,
    available: Vec<Arc<Mutex<RusshSftpClient>>>,
}

struct TransferQueue {
    tasks: Vec<TransferTask>,
    pending: VecDeque<usize>,
    max_concurrent: usize,
}

struct SharedProgress {
    transferred: AtomicU64,
    total: AtomicU64,
    speed: AtomicU64,
    cancelled: Arc<AtomicBool>,
    scanning: AtomicBool,
    current_file: std::sync::RwLock<Option<String>>,
    current_file_transferred: AtomicU64,
    current_file_total: AtomicU64,
}

#[derive(Clone)]
struct TransferTask {
    id: usize,
    operation: TransferOperation,
    state: TransferTaskState,
    shared_progress: Arc<SharedProgress>,
    error: Option<String>,
}

#[derive(Clone, PartialEq)]
enum TransferTaskState {
    Pending,
    Running,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Clone)]
enum TransferOperation {
    Upload {
        local_path: PathBuf,
        remote_path: String,
        is_dir: bool,
        remote_dir: String,
    },
    Download {
        remote_path: String,
        local_path: PathBuf,
        is_dir: bool,
        local_dir: PathBuf,
    },
    DeleteRemote {
        entries: Vec<FileItem>,
        remote_dir: String,
    },
    DeleteLocal {
        entries: Vec<FileItem>,
        local_dir: PathBuf,
    },
}

#[derive(Clone)]
struct PendingTransfer {
    name: String,
    local_path: PathBuf,
    remote_path: String,
    is_dir: bool,
    has_conflict: bool,
}

#[derive(Clone)]
struct LocalFileEntry {
    name: String,
    size: u64,
    modified: SystemTime,
    is_dir: bool,
    permissions: String,
}

impl TransferClientPool {
    fn new(config: SshConnectConfig, max_size: usize) -> Self {
        Self {
            config,
            max_size,
            total_created: 0,
            available: Vec::new(),
        }
    }
}

impl TransferQueue {
    fn new(max_concurrent: usize) -> Self {
        Self {
            tasks: Vec::new(),
            pending: VecDeque::new(),
            max_concurrent,
        }
    }

    fn running_count(&self) -> usize {
        self.tasks
            .iter()
            .filter(|task| task.state == TransferTaskState::Running)
            .count()
    }

    fn has_active(&self) -> bool {
        self.tasks.iter().any(|task| {
            task.state == TransferTaskState::Running || task.state == TransferTaskState::Pending
        })
    }

    fn enqueue(&mut self, task: TransferTask) {
        self.pending.push_back(task.id);
        self.tasks.push(task);
    }

    fn next_startable(&mut self) -> Vec<TransferTask> {
        let mut startable = Vec::new();
        let mut available_slots = self.max_concurrent.saturating_sub(self.running_count());

        while available_slots > 0 {
            let Some(task_id) = self.pending.pop_front() else {
                break;
            };

            let Some(task) = self.tasks.iter_mut().find(|task| task.id == task_id) else {
                continue;
            };

            if task.state != TransferTaskState::Pending {
                continue;
            }

            task.state = TransferTaskState::Running;
            startable.push(task.clone());
            available_slots = available_slots.saturating_sub(1);
        }

        startable
    }

    fn active_tasks(&self) -> Vec<TransferTask> {
        self.tasks
            .iter()
            .filter(|task| {
                task.state == TransferTaskState::Running || task.state == TransferTaskState::Pending
            })
            .cloned()
            .collect()
    }
}

async fn acquire_transfer_client(
    pool: Arc<Mutex<TransferClientPool>>,
) -> anyhow::Result<Arc<Mutex<RusshSftpClient>>> {
    let config = {
        let mut pool_guard = pool.lock().await;
        if let Some(client) = pool_guard.available.pop() {
            return Ok(client);
        }

        if pool_guard.total_created >= pool_guard.max_size {
            return Err(anyhow::anyhow!("Transfer client pool exhausted"));
        }

        pool_guard.total_created += 1;
        pool_guard.config.clone()
    };

    match RusshSftpClient::connect(config).await {
        Ok(client) => Ok(Arc::new(Mutex::new(client))),
        Err(error) => {
            let mut pool_guard = pool.lock().await;
            pool_guard.total_created = pool_guard.total_created.saturating_sub(1);
            Err(error)
        }
    }
}

async fn release_transfer_client(
    pool: Arc<Mutex<TransferClientPool>>,
    client: Arc<Mutex<RusshSftpClient>>,
) {
    let mut pool_guard = pool.lock().await;
    pool_guard.available.push(client);
}

fn format_permissions(mode: u32, is_dir: bool) -> String {
    let mut result = String::with_capacity(10);

    result.push(if is_dir { 'd' } else { '-' });

    result.push(if mode & 0o400 != 0 { 'r' } else { '-' });
    result.push(if mode & 0o200 != 0 { 'w' } else { '-' });
    result.push(if mode & 0o100 != 0 { 'x' } else { '-' });

    result.push(if mode & 0o040 != 0 { 'r' } else { '-' });
    result.push(if mode & 0o020 != 0 { 'w' } else { '-' });
    result.push(if mode & 0o010 != 0 { 'x' } else { '-' });

    result.push(if mode & 0o004 != 0 { 'r' } else { '-' });
    result.push(if mode & 0o002 != 0 { 'w' } else { '-' });
    result.push(if mode & 0o001 != 0 { 'x' } else { '-' });

    result
}

fn format_local_permissions(metadata: &std::fs::Metadata, is_dir: bool) -> String {
    #[cfg(unix)]
    {
        format_permissions(metadata.permissions().mode(), is_dir)
    }

    #[cfg(windows)]
    {
        format_windows_permissions(metadata, is_dir)
    }

    #[cfg(not(any(unix, windows)))]
    {
        let mut result = String::with_capacity(10);
        result.push(if is_dir { 'd' } else { '-' });
        if metadata.permissions().readonly() {
            result.push_str("r--r--r--");
        } else {
            result.push_str("rw-rw-rw-");
        }
        result
    }
}

#[cfg(windows)]
fn format_windows_permissions(metadata: &std::fs::Metadata, is_dir: bool) -> String {
    const FILE_ATTRIBUTE_READONLY: u32 = 0x0000_0001;
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x0000_0002;
    const FILE_ATTRIBUTE_SYSTEM: u32 = 0x0000_0004;
    const FILE_ATTRIBUTE_ARCHIVE: u32 = 0x0000_0020;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
    const FILE_ATTRIBUTE_COMPRESSED: u32 = 0x0000_0800;
    const FILE_ATTRIBUTE_ENCRYPTED: u32 = 0x0000_4000;

    let attributes = metadata.file_attributes();
    let readonly = attributes & FILE_ATTRIBUTE_READONLY != 0 || metadata.permissions().readonly();

    let mut result = String::with_capacity(10);
    result.push(if is_dir { 'd' } else { '-' });
    result.push('r');
    result.push(if readonly { '-' } else { 'w' });
    result.push(if is_dir { 'x' } else { '-' });
    result.push(if attributes & FILE_ATTRIBUTE_HIDDEN != 0 {
        'h'
    } else {
        '-'
    });
    result.push(if attributes & FILE_ATTRIBUTE_SYSTEM != 0 {
        's'
    } else {
        '-'
    });
    result.push(if attributes & FILE_ATTRIBUTE_ARCHIVE != 0 {
        'a'
    } else {
        '-'
    });
    result.push(if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        'l'
    } else {
        '-'
    });
    result.push(if attributes & FILE_ATTRIBUTE_COMPRESSED != 0 {
        'c'
    } else {
        '-'
    });
    result.push(if attributes & FILE_ATTRIBUTE_ENCRYPTED != 0 {
        'e'
    } else {
        '-'
    });

    result
}

fn format_speed(bytes_per_sec: f64) -> String {
    if bytes_per_sec >= 1024.0 * 1024.0 {
        format!("{:.1} MB/s", bytes_per_sec / (1024.0 * 1024.0))
    } else if bytes_per_sec >= 1024.0 {
        format!("{:.1} KB/s", bytes_per_sec / 1024.0)
    } else {
        format!("{:.0} B/s", bytes_per_sec)
    }
}

fn join_remote_path(base: &str, name: &str) -> String {
    if base == "." || base.is_empty() {
        name.to_string()
    } else if base == "/" {
        format!("/{}", name)
    } else {
        format!("{}/{}", base, name)
    }
}

#[derive(Clone)]
pub(crate) struct ActiveExtract {
    name: String,
}

struct RemoteCommandOutput {
    stdout: String,
    stderr: String,
    exit_status: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ArchiveKind {
    Zip,
    Tar,
    TarGz,
    Tgz,
    TarBz2,
    Tbz2,
    TarXz,
    Txz,
    Gzip,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExtractConflictAction {
    Overwrite,
    SkipExisting,
}

pub(crate) fn archive_kind_for_name(name: &str) -> Option<ArchiveKind> {
    let lower = name.to_lowercase();
    [
        (".tar.gz", ArchiveKind::TarGz),
        (".tar.bz2", ArchiveKind::TarBz2),
        (".tar.xz", ArchiveKind::TarXz),
        (".tgz", ArchiveKind::Tgz),
        (".tbz2", ArchiveKind::Tbz2),
        (".txz", ArchiveKind::Txz),
        (".tar", ArchiveKind::Tar),
        (".zip", ArchiveKind::Zip),
        (".gz", ArchiveKind::Gzip),
    ]
    .into_iter()
    .find_map(|(suffix, kind)| lower.ends_with(suffix).then_some(kind))
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn remote_path_parent(path: &str) -> String {
    if path == "/" || path.is_empty() {
        return "/".to_string();
    }
    let trimmed = path.trim_end_matches('/');
    match trimmed.rfind('/') {
        Some(0) => "/".to_string(),
        Some(idx) => trimmed[..idx].to_string(),
        None => ".".to_string(),
    }
}

pub(crate) fn build_remote_extract_command(
    path: &str,
    name: &str,
    action: ExtractConflictAction,
) -> Option<String> {
    let quoted_path = shell_quote(path);
    let quoted_parent = shell_quote(&remote_path_parent(path));
    let tar_skip = match action {
        ExtractConflictAction::Overwrite => "",
        ExtractConflictAction::SkipExisting => " --skip-old-files",
    };

    match (archive_kind_for_name(name)?, action) {
        (ArchiveKind::Zip, ExtractConflictAction::Overwrite) => {
            Some(format!("unzip -o -- {quoted_path} -d {quoted_parent}"))
        }
        (ArchiveKind::Zip, ExtractConflictAction::SkipExisting) => {
            Some(format!("unzip -n -- {quoted_path} -d {quoted_parent}"))
        }
        (ArchiveKind::Tar, _) => Some(format!(
            "tar{tar_skip} -xf {quoted_path} -C {quoted_parent}"
        )),
        (ArchiveKind::TarGz | ArchiveKind::Tgz, _) => Some(format!(
            "tar{tar_skip} -xzf {quoted_path} -C {quoted_parent}"
        )),
        (ArchiveKind::TarBz2 | ArchiveKind::Tbz2, _) => Some(format!(
            "tar{tar_skip} -xjf {quoted_path} -C {quoted_parent}"
        )),
        (ArchiveKind::TarXz | ArchiveKind::Txz, _) => Some(format!(
            "tar{tar_skip} -xJf {quoted_path} -C {quoted_parent}"
        )),
        (ArchiveKind::Gzip, ExtractConflictAction::Overwrite) => {
            Some(format!("gzip -dkf -- {quoted_path}"))
        }
        (ArchiveKind::Gzip, ExtractConflictAction::SkipExisting) => Some(format!(
            "test -e {} || gzip -dk -- {quoted_path}",
            shell_quote(&remote_gzip_target_path(path))
        )),
    }
}

fn remote_gzip_target_path(path: &str) -> String {
    path.strip_suffix(".gz")
        .or_else(|| path.strip_suffix(".GZ"))
        .unwrap_or(path)
        .to_string()
}

fn build_archive_top_level_conflict_check_command(path: &str, list_command: String) -> String {
    let quoted_parent = shell_quote(&remote_path_parent(path));
    format!(
        "parent={quoted_parent}; tmp=$(mktemp) || exit 2; if ! {list_command} > \"$tmp\" 2>/dev/null; then rm -f \"$tmp\"; exit 2; fi; awk -F/ 'NF {{ print $1 }}' \"$tmp\" | sort -u | while IFS= read -r entry; do [ -n \"$entry\" ] || continue; if [ -e \"$parent/$entry\" ]; then printf '%s\\n' \"$entry\"; exit 7; fi; done; status=$?; rm -f \"$tmp\"; if [ \"$status\" -eq 7 ]; then exit 0; fi; exit 1"
    )
}

pub(crate) fn build_remote_extract_conflict_check_command(
    path: &str,
    name: &str,
) -> Option<String> {
    let quoted_path = shell_quote(path);
    match archive_kind_for_name(name)? {
        ArchiveKind::Zip => Some(build_archive_top_level_conflict_check_command(
            path,
            format!("unzip -Z1 -- {quoted_path}"),
        )),
        ArchiveKind::Tar
        | ArchiveKind::TarGz
        | ArchiveKind::Tgz
        | ArchiveKind::TarBz2
        | ArchiveKind::Tbz2
        | ArchiveKind::TarXz
        | ArchiveKind::Txz => Some(build_archive_top_level_conflict_check_command(
            path,
            format!("tar -tf {quoted_path}"),
        )),
        ArchiveKind::Gzip => Some(format!(
            "if [ -e {} ]; then exit 0; else exit 1; fi",
            shell_quote(&remote_gzip_target_path(path))
        )),
    }
}

pub(crate) async fn exec_remote_command(
    session_manager: Arc<SshSessionManager>,
    command: &str,
) -> anyhow::Result<String> {
    let output = exec_remote_command_output(session_manager, command).await?;
    if output.exit_status != 0 {
        anyhow::bail!(
            "remote command exited with status {}: {}",
            output.exit_status,
            output.stderr
        );
    }
    Ok(output.stdout)
}

async fn exec_remote_command_output(
    session_manager: Arc<SshSessionManager>,
    command: &str,
) -> anyhow::Result<RemoteCommandOutput> {
    let mut channel = session_manager.open_channel().await?;
    channel.exec(command).await?;

    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut exit_status = 0u32;

    while let Some(event) = channel.recv().await {
        match event {
            ChannelEvent::Data(data) => stdout.extend(data),
            ChannelEvent::ExtendedData { data, .. } => stderr.extend(data),
            ChannelEvent::ExitStatus(status) => exit_status = status,
            ChannelEvent::ExitSignal {
                signal_name,
                error_message,
            } => {
                anyhow::bail!("remote command failed with signal {signal_name}: {error_message}");
            }
            ChannelEvent::Eof | ChannelEvent::Close => break,
        }
    }

    let _ = channel.close().await;
    Ok(RemoteCommandOutput {
        stdout: String::from_utf8_lossy(&stdout).to_string(),
        stderr: String::from_utf8_lossy(&stderr).to_string(),
        exit_status,
    })
}

pub(crate) async fn remote_extract_has_conflict(
    session_manager: Arc<SshSessionManager>,
    command: &str,
) -> anyhow::Result<bool> {
    let output = exec_remote_command_output(session_manager, command).await?;
    match output.exit_status {
        0 => Ok(true),
        1 => Ok(false),
        status => anyhow::bail!(
            "remote conflict check exited with status {}: {}",
            status,
            output.stderr
        ),
    }
}

fn should_apply_remote_listing(current_path: &str, listed_path: &str) -> bool {
    current_path == listed_path
}

fn should_apply_local_listing(
    current_path: &std::path::Path,
    listed_path: &std::path::Path,
) -> bool {
    current_path == listed_path
}

fn is_valid_entry_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains('\0')
}

fn breadcrumb_item(label: impl Into<SharedString>) -> BreadcrumbItem {
    BreadcrumbItem::new(label)
        .flex_shrink()
        .min_w(px(0.))
        .max_w(px(BREADCRUMB_ITEM_MAX_WIDTH))
        .overflow_hidden()
        .text_ellipsis()
}

fn generate_unique_name(
    original_name: &str,
    existing_names: &std::collections::HashSet<String>,
) -> String {
    let (stem, ext) = if let Some(dot_pos) = original_name.rfind('.') {
        (
            original_name[..dot_pos].to_string(),
            Some(original_name[dot_pos..].to_string()),
        )
    } else {
        (original_name.to_string(), None)
    };

    let mut counter = 1;
    loop {
        let new_name = if counter == 1 {
            if let Some(ref ext) = ext {
                format!("{} (copy){}", stem, ext)
            } else {
                format!("{} (copy)", stem)
            }
        } else {
            if let Some(ref ext) = ext {
                format!("{} (copy {}){}", stem, counter, ext)
            } else {
                format!("{} (copy {})", stem, counter)
            }
        };

        if !existing_names.contains(&new_name) {
            return new_name;
        }
        counter += 1;
    }
}

fn rename_conflicting_transfers(
    mut transfers: Vec<PendingTransfer>,
    is_upload: bool,
    existing_names: std::collections::HashSet<String>,
) -> Vec<PendingTransfer> {
    let mut used_names = existing_names;

    for transfer in &mut transfers {
        if transfer.has_conflict {
            let new_name = generate_unique_name(&transfer.name, &used_names);
            used_names.insert(new_name.clone());

            if is_upload {
                let dir_part = if let Some(slash_pos) = transfer.remote_path.rfind('/') {
                    Some(transfer.remote_path[..=slash_pos].to_string())
                } else {
                    None
                };

                transfer.remote_path = if let Some(dir) = dir_part {
                    format!("{}{}", dir, new_name)
                } else {
                    new_name.clone()
                };
            } else {
                if let Some(parent) = transfer.local_path.parent() {
                    transfer.local_path = parent.join(&new_name);
                }
            }

            transfer.name = new_name;
        }
    }
    transfers
}

pub struct SftpView {
    connection_state: ConnectionState,
    sftp_config: SshConnectConfig,
    sftp_client: Option<Arc<Mutex<RusshSftpClient>>>,

    /// 原始连接信息，用于打开 SSH 终端
    stored_connection: StoredConnection,

    local_current_path: PathBuf,
    remote_current_path: String,

    local_history: Vec<PathBuf>,
    local_history_index: usize,
    remote_history: Vec<String>,
    remote_history_index: usize,

    local_panel: Entity<FileListPanel>,
    remote_panel: Entity<FileListPanel>,

    local_path_editing: bool,
    remote_path_editing: bool,
    local_path_input: Entity<InputState>,
    remote_path_input: Entity<InputState>,

    transfer_queue: TransferQueue,
    next_task_id: usize,
    transfer_client_pool: Arc<Mutex<TransferClientPool>>,
    active_extract: Option<ActiveExtract>,

    focus_handle: FocusHandle,

    is_dragging_over_local: bool,
    is_dragging_over_remote: bool,

    remote_loading: bool,

    /// 最近一次成功列举并展示的远程目录，用于列举失败时回退路径栏
    remote_last_listed_path: Option<String>,

    progress_refresh_task: Option<gpui::Task<()>>,
    _subscriptions: Vec<gpui::Subscription>,

    connection_name: String,

    /// 标签页序号（用于多实例显示）
    tab_index: Option<usize>,

    /// B3：首次连接未知主机被拒时记录的新指纹；
    /// 为 Some 时错误覆盖层渲染"信任新主机并连接"按钮。
    unknown_host_fingerprint: Option<String>,
}

fn initial_remote_path(configured_path: Option<&str>) -> String {
    configured_path
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .unwrap_or(".")
        .to_string()
}

fn resolved_remote_path(requested_path: &str, real_path: Option<String>) -> String {
    real_path.unwrap_or_else(|| requested_path.to_string())
}

impl SftpView {
    pub fn connection_id(&self) -> Option<i64> {
        self.stored_connection.id
    }

    pub fn new(conn: StoredConnection, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::new_with_index(conn, None, window, cx)
    }

    pub fn new_with_index(
        conn: StoredConnection,
        tab_index: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let ssh_params = conn
            .to_ssh_params()
            .expect("StoredConnection should contain valid SSH params");

        let config = ssh_params.to_connect_config();

        let focus_handle = cx.focus_handle();
        let local_current_path = ssh_params
            .sftp_local_directory
            .clone()
            .map(PathBuf::from)
            .unwrap_or_else(|| dirs::home_dir().unwrap_or_else(|| PathBuf::from("/")));
        let remote_current_path = initial_remote_path(ssh_params.sftp_remote_directory.as_deref());

        let local_panel = cx.new(|cx| {
            FileListPanel::new(
                local_current_path.to_string_lossy().to_string(),
                false,
                window,
                cx,
            )
        });

        let remote_panel_path = remote_current_path.clone();
        let remote_panel =
            cx.new(|cx| FileListPanel::new(remote_panel_path.clone(), true, window, cx));

        let local_path_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(t!("Placeholder.path")));
        let remote_path_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(t!("Placeholder.path")));

        let mut subscriptions = Vec::new();

        subscriptions.push(cx.subscribe_in(
            &local_panel,
            window,
            |this, _state, event: &FileListPanelEvent, window, cx| match event {
                FileListPanelEvent::ItemDoubleClicked {
                    name,
                    full_path: _,
                    is_dir,
                } => {
                    this.on_local_item_double_click(name.clone(), *is_dir, cx);
                }
                FileListPanelEvent::PathChanged(path) => {
                    this.on_local_path_changed(path.clone(), cx);
                }
                _ => {
                    this.handle_local_context_menu_event(event, window, cx);
                }
            },
        ));

        subscriptions.push(cx.subscribe_in(
            &remote_panel,
            window,
            |this, _state, event: &FileListPanelEvent, window, cx| match event {
                FileListPanelEvent::ItemDoubleClicked {
                    name,
                    full_path,
                    is_dir,
                } => {
                    this.on_remote_item_double_click(
                        name.clone(),
                        full_path.clone(),
                        *is_dir,
                        window,
                        cx,
                    );
                }
                FileListPanelEvent::PathChanged(path) => {
                    this.on_remote_path_changed(path.clone(), cx);
                }
                _ => {
                    this.handle_remote_context_menu_event(event, window, cx);
                }
            },
        ));

        subscriptions.push(cx.subscribe_in(
            &local_path_input,
            window,
            |this, _, event: &gpui_component::input::InputEvent, window, cx| match event {
                gpui_component::input::InputEvent::PressEnter { .. } => {
                    this.confirm_local_path(window, cx);
                }
                gpui_component::input::InputEvent::Blur => {
                    this.cancel_local_path_editing(cx);
                }
                _ => {}
            },
        ));

        subscriptions.push(cx.subscribe_in(
            &remote_path_input,
            window,
            |this, _, event: &gpui_component::input::InputEvent, window, cx| match event {
                gpui_component::input::InputEvent::PressEnter { .. } => {
                    this.confirm_remote_path(window, cx);
                }
                gpui_component::input::InputEvent::Blur => {
                    this.cancel_remote_path_editing(cx);
                }
                _ => {}
            },
        ));

        let transfer_client_pool = Arc::new(Mutex::new(TransferClientPool::new(
            config.clone(),
            MAX_CONCURRENT_TRANSFERS,
        )));

        let mut view = Self {
            connection_state: ConnectionState::Disconnected { error: None },
            sftp_config: config,
            sftp_client: None,
            stored_connection: conn.clone(),
            local_current_path: local_current_path.clone(),
            remote_current_path: remote_current_path.clone(),
            local_history: vec![local_current_path.clone()],
            local_history_index: 0,
            remote_history: vec![remote_current_path],
            remote_history_index: 0,
            local_panel,
            remote_panel,
            local_path_editing: false,
            remote_path_editing: false,
            local_path_input,
            remote_path_input,
            transfer_queue: TransferQueue::new(MAX_CONCURRENT_TRANSFERS),
            next_task_id: 0,
            transfer_client_pool,
            active_extract: None,
            focus_handle,
            is_dragging_over_local: false,
            is_dragging_over_remote: false,
            remote_loading: false,
            remote_last_listed_path: None,
            progress_refresh_task: None,
            _subscriptions: subscriptions,
            connection_name: conn.name,
            tab_index,
            unknown_host_fingerprint: None,
        };

        view.refresh_local_dir(cx);
        view.connect(cx);

        view
    }

    fn connect(&mut self, cx: &mut Context<Self>) {
        self.connection_state = ConnectionState::Connecting;
        self.unknown_host_fingerprint = None;
        let config = self.sftp_config.clone();
        let requested_remote_path = self.remote_current_path.clone();

        tracing::info!(
            "Connecting to SFTP server: {}@{}",
            config.username,
            config.host
        );

        let task = Tokio::spawn(cx, async move {
            let mut client = RusshSftpClient::connect(config).await?;
            // 优先解析用户配置的初始目录；留空时回退到服务器默认目录 `.`
            let real_path = match client.realpath(&requested_remote_path).await {
                Ok(path) => Some(path),
                Err(err) => {
                    tracing::warn!(
                        "Failed to resolve remote path {}: {}",
                        requested_remote_path,
                        err
                    );
                    None
                }
            };
            Ok::<_, anyhow::Error>((client, real_path, requested_remote_path))
        });

        cx.spawn(async move |this, cx| match task.await {
            Ok(Ok((client, real_path, requested_remote_path))) => {
                tracing::info!("SFTP connection established successfully");
                let client = Arc::new(Mutex::new(client));

                let _ = this.update(cx, |this, cx| {
                    this.sftp_client = Some(client);
                    this.connection_state = ConnectionState::Connected;
                    this.set_connection_active(true, cx);

                    let path = resolved_remote_path(&requested_remote_path, real_path);
                    tracing::info!("Initial remote directory: {}", path);
                    this.remote_current_path = path.clone();
                    this.remote_history = vec![path];
                    this.remote_history_index = 0;

                    cx.notify();
                });
                let _ = this.update(cx, |this, cx| {
                    this.refresh_remote_dir(cx);
                });
            }
            Ok(Err(e)) => {
                let mut error_msg = format!("{}", e);
                tracing::error!("SFTP connection failed: {}", error_msg);
                let _ = this.update(cx, |this, cx| {
                    // B3：未知主机被拒时从 ssh 层取出指纹（靠 NEW_HOST 哨兵识别，
                    // 不依赖 russh 的错误文案），覆盖层据此渲染信任按钮。
                    this.unknown_host_fingerprint = None;
                    if let Some((old_fingerprint, new_fingerprint)) =
                        ssh::take_key_change_fingerprints(
                            &this.sftp_config.host,
                            this.sftp_config.port,
                        )
                    {
                        if old_fingerprint == ssh::UNKNOWN_HOST_SENTINEL {
                            // russh 原文固定为 "Unknown server key"，对用户是纯噪音，
                            // 替换为引导文案（原文已在上面的 error 日志留痕）。
                            this.unknown_host_fingerprint = Some(new_fingerprint.clone());
                            error_msg = t!(
                                "Connection.unknown_host_fingerprint",
                                fingerprint = new_fingerprint
                            )
                            .to_string();
                        }
                    }
                    this.connection_state = ConnectionState::Disconnected {
                        error: Some(error_msg),
                    };
                    this.set_connection_active(false, cx);
                    cx.notify();
                });
            }
            Err(e) => {
                let error_msg = format!("Task error: {}", e);
                tracing::error!("SFTP connection task error: {}", error_msg);
                let _ = this.update(cx, |this, cx| {
                    this.connection_state = ConnectionState::Disconnected {
                        error: Some(error_msg),
                    };
                    this.set_connection_active(false, cx);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn set_connection_active(&self, active: bool, cx: &mut Context<Self>) {
        set_connection_active(self.stored_connection.id, active, cx);
    }

    fn reconnect(&mut self, cx: &mut Context<Self>) {
        self.sftp_client = None;
        self.transfer_client_pool = Arc::new(Mutex::new(TransferClientPool::new(
            self.sftp_config.clone(),
            MAX_CONCURRENT_TRANSFERS,
        )));
        self.connect(cx);
    }

    /// B3：用户确认"信任新主机并连接"：把暂存的公钥写入 known_hosts 后走原有 reconnect 流程。
    fn trust_new_host_and_reconnect(&mut self, cx: &mut Context<Self>) {
        let host = self.sftp_config.host.clone();
        let port = self.sftp_config.port;
        match ssh::trust_pending_host_key(&host, port) {
            Ok(true) => {
                self.unknown_host_fingerprint = None;
                self.reconnect(cx);
            }
            Ok(false) => {
                tracing::warn!(
                    "{}",
                    t!(
                        "Notification.trust_new_host_missing",
                        host = host,
                        port = port
                    )
                );
            }
            Err(err) => {
                tracing::error!(
                    "{}",
                    t!(
                        "Notification.trust_new_host_failed",
                        host = host,
                        port = port,
                        error = err.to_string()
                    )
                );
                self.connection_state = ConnectionState::Disconnected {
                    error: Some(err.to_string()),
                };
                cx.notify();
            }
        }
    }

    fn refresh_local_dir(&mut self, cx: &mut Context<Self>) {
        self.refresh_local_dir_inner(None, cx);
    }

    fn refresh_local_dir_with_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_local_dir_inner(Some(window), cx);
    }

    fn refresh_local_dir_inner(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let mut entries = Vec::new();

        tracing::info!("Refreshing local directory: {:?}", self.local_current_path);

        let path = self.local_current_path.clone();
        self.local_panel.update(cx, |panel, cx| {
            panel.set_current_path(path.to_string_lossy().to_string(), cx);
        });
        cx.notify();

        match std::fs::read_dir(&self.local_current_path) {
            Ok(dir_entries) => {
                for entry in dir_entries.flatten() {
                    if let Ok(metadata) = entry.metadata() {
                        let is_dir = metadata.is_dir();
                        entries.push(FileItem {
                            name: entry.file_name().to_string_lossy().to_string(),
                            size: metadata.len(),
                            modified: metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                            is_dir,
                            permissions: format_local_permissions(&metadata, is_dir),
                        });
                    }
                }

                tracing::info!("Found {} local entries", entries.len());
            }
            Err(e) => {
                tracing::error!("Failed to read local directory: {}", e);
                if let Some(window) = window {
                    window.push_notification(
                        Notification::error(t!("Error.read_dir_failed", error = e)),
                        cx,
                    );
                }
            }
        }

        self.local_panel.update(cx, |panel, cx| {
            panel.set_items(entries, cx);
        });
    }

    fn refresh_remote_dir(&mut self, cx: &mut Context<Self>) {
        self.refresh_remote_dir_inner(None, cx);
    }

    fn refresh_remote_dir_with_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_remote_dir_inner(Some(window), cx);
    }

    fn refresh_remote_dir_inner(&mut self, _window: Option<&mut Window>, cx: &mut Context<Self>) {
        let Some(client) = self.sftp_client.clone() else {
            tracing::warn!("Cannot refresh remote dir: client not connected");
            return;
        };

        let path = self.remote_current_path.clone();
        tracing::info!("Refreshing remote directory: {}", path);
        let remote_panel = self.remote_panel.clone();

        self.remote_loading = true;
        self.remote_panel.update(cx, |panel, cx| {
            panel.set_current_path(path.clone(), cx);
        });
        cx.notify();

        let listed_path = path.clone();
        let task = Tokio::spawn(cx, async move {
            let mut client = client.lock().await;
            client.list_dir(&path).await
        });

        let view = cx.entity().downgrade();
        cx.spawn(async move |_entity: WeakEntity<Self>, cx: &mut AsyncApp| {
            match task.await {
                Ok(Ok(entries)) => {
                    tracing::info!("Found {} remote entries", entries.len());
                    let items: Vec<FileItem> = entries
                        .into_iter()
                        .map(|e| FileItem {
                            name: e.name,
                            size: e.size,
                            modified: e.modified,
                            is_dir: e.is_dir,
                            permissions: format_permissions(e.permissions, e.is_dir),
                        })
                        .collect();
                    let _ = view.update(cx, |this, cx| {
                        if should_apply_remote_listing(&this.remote_current_path, &listed_path) {
                            this.remote_last_listed_path = Some(listed_path.clone());
                            let _ = remote_panel.update(cx, |panel, cx| {
                                panel.set_items(items, cx);
                            });
                        }
                    });
                }
                Ok(Err(e)) => {
                    let _ = view.update(cx, |this, cx| {
                        if should_apply_remote_listing(&this.remote_current_path, &listed_path) {
                            tracing::error!("Failed to list remote directory: {}", e);
                            this.revert_remote_path_after_listing_failure(&listed_path, cx);
                            this.push_notification(
                                Notification::error(t!("Error.read_dir_failed", error = e)),
                                cx,
                            );
                        }
                    });
                }
                Err(e) => {
                    let _ = view.update(cx, |this, cx| {
                        if should_apply_remote_listing(&this.remote_current_path, &listed_path) {
                            tracing::error!("Task error: {}", e);
                            this.revert_remote_path_after_listing_failure(&listed_path, cx);
                            this.push_notification(
                                Notification::error(t!("Error.read_dir_failed", error = e)),
                                cx,
                            );
                        }
                    });
                }
            }
            let _ = view.update(cx, |this, cx| {
                this.remote_loading = false;
                cx.notify();
            });
        })
        .detach();
    }

    /// 列举失败时回退到最近一次成功展示的路径，
    /// 避免路径栏停留在不可达目录、而文件列表仍显示旧内容。
    fn revert_remote_path_after_listing_failure(
        &mut self,
        failed_path: &str,
        cx: &mut Context<Self>,
    ) {
        if self.remote_current_path != failed_path {
            return;
        }
        let Some(last_listed) = self.remote_last_listed_path.clone() else {
            return;
        };

        self.remote_current_path = last_listed.clone();
        match self
            .remote_history
            .iter()
            .rposition(|path| path == &last_listed)
        {
            Some(pos) => {
                self.remote_history.truncate(pos + 1);
                self.remote_history_index = pos;
            }
            None => {
                // 历史中已不含该路径（如导航结果乱序），丢弃失败项后补回
                self.remote_history.truncate(self.remote_history_index);
                self.remote_history.push(last_listed.clone());
                self.remote_history_index = self.remote_history.len() - 1;
            }
        }
        self.remote_panel.update(cx, |panel, cx| {
            panel.set_current_path(last_listed, cx);
        });
        cx.notify();
    }

    fn on_local_item_double_click(&mut self, name: String, is_dir: bool, cx: &mut Context<Self>) {
        if name == ".." {
            self.go_up_local(cx);
        } else if is_dir {
            self.local_current_path.push(&name);
            self.push_local_history(self.local_current_path.clone());
            self.refresh_local_dir(cx);
        }
        cx.notify();
    }

    fn on_remote_item_double_click(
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

    fn navigate_local_to(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        cx.stop_propagation();
        self.local_current_path = path;
        self.push_local_history(self.local_current_path.clone());
        self.refresh_local_dir(cx);
        cx.notify();
    }

    fn navigate_remote_to(&mut self, path: String, cx: &mut Context<Self>) {
        cx.stop_propagation();
        self.remote_current_path = path;
        self.push_remote_history(self.remote_current_path.clone());
        self.refresh_remote_dir(cx);
        cx.notify();
    }

    fn on_local_path_changed(&mut self, path: String, cx: &mut Context<Self>) {
        self.local_current_path = PathBuf::from(&path);
        self.push_local_history(self.local_current_path.clone());
        self.refresh_local_dir(cx);
        cx.notify();
    }

    fn on_remote_path_changed(&mut self, path: String, cx: &mut Context<Self>) {
        self.remote_current_path = path;
        self.push_remote_history(self.remote_current_path.clone());
        self.refresh_remote_dir(cx);
        cx.notify();
    }

    fn go_up_local(&mut self, cx: &mut Context<Self>) {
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

    fn go_up_remote(&mut self, cx: &mut Context<Self>) {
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

    fn push_local_history(&mut self, path: PathBuf) {
        if self.local_history_index + 1 < self.local_history.len() {
            self.local_history.truncate(self.local_history_index + 1);
        }
        if self.local_history.last() != Some(&path) {
            self.local_history.push(path);
            self.local_history_index = self.local_history.len() - 1;
        }
    }

    fn push_remote_history(&mut self, path: String) {
        if self.remote_history_index + 1 < self.remote_history.len() {
            self.remote_history.truncate(self.remote_history_index + 1);
        }
        if self.remote_history.last() != Some(&path) {
            self.remote_history.push(path);
            self.remote_history_index = self.remote_history.len() - 1;
        }
    }

    fn go_back_local(&mut self, cx: &mut Context<Self>) {
        if self.local_history_index > 0 {
            self.local_history_index -= 1;
            self.local_current_path = self.local_history[self.local_history_index].clone();
            self.refresh_local_dir(cx);
            cx.notify();
        }
    }

    fn go_forward_local(&mut self, cx: &mut Context<Self>) {
        if self.local_history_index + 1 < self.local_history.len() {
            self.local_history_index += 1;
            self.local_current_path = self.local_history[self.local_history_index].clone();
            self.refresh_local_dir(cx);
            cx.notify();
        }
    }

    fn go_back_remote(&mut self, cx: &mut Context<Self>) {
        if self.remote_history_index > 0 {
            self.remote_history_index -= 1;
            self.remote_current_path = self.remote_history[self.remote_history_index].clone();
            self.refresh_remote_dir(cx);
            cx.notify();
        }
    }

    fn go_forward_remote(&mut self, cx: &mut Context<Self>) {
        if self.remote_history_index + 1 < self.remote_history.len() {
            self.remote_history_index += 1;
            self.remote_current_path = self.remote_history[self.remote_history_index].clone();
            self.refresh_remote_dir(cx);
            cx.notify();
        }
    }

    fn can_go_back_local(&self) -> bool {
        self.local_history_index > 0
    }

    fn can_go_forward_local(&self) -> bool {
        self.local_history_index + 1 < self.local_history.len()
    }

    fn can_go_back_remote(&self) -> bool {
        self.remote_history_index > 0
    }

    fn can_go_forward_remote(&self) -> bool {
        self.remote_history_index + 1 < self.remote_history.len()
    }

    fn start_local_path_editing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.local_path_editing = true;
        let path = self.local_current_path.to_string_lossy().to_string();
        self.local_path_input.update(cx, |state, cx| {
            state.set_value(&path, window, cx);
            state.focus(window, cx);
        });
        cx.notify();
    }

    fn start_remote_path_editing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.remote_path_editing = true;
        let remote_path = self.remote_current_path.clone();
        self.remote_path_input.update(cx, |state, cx| {
            state.set_value(&remote_path, window, cx);
            state.focus(window, cx);
        });
        cx.notify();
    }

    fn confirm_local_path(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    fn confirm_remote_path(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let new_path = self.remote_path_input.read(cx).text().to_string();
        self.remote_path_editing = false;
        if !new_path.is_empty() && new_path != self.remote_current_path {
            self.remote_current_path = new_path;
            self.push_remote_history(self.remote_current_path.clone());
            self.refresh_remote_dir_with_window(window, cx);
        }
        cx.notify();
    }

    fn cancel_local_path_editing(&mut self, cx: &mut Context<Self>) {
        self.local_path_editing = false;
        cx.notify();
    }

    fn cancel_remote_path_editing(&mut self, cx: &mut Context<Self>) {
        self.remote_path_editing = false;
        cx.notify();
    }

    fn upload_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(client) = self.sftp_client.clone() else {
            return;
        };

        let selected_entries = self.local_panel.read(cx).selected_items(cx);
        if selected_entries.is_empty() {
            return;
        }

        let local_path = self.local_current_path.clone();
        let remote_path = self.remote_current_path.clone();
        let view = cx.entity().clone();

        let list_task = Tokio::spawn(cx, {
            let client = client.clone();
            let remote_path = remote_path.clone();
            async move {
                let mut client_guard = client.lock().await;
                client_guard.list_dir(&remote_path).await
            }
        });

        window
            .spawn(cx, async move |cx| {
                let remote_names: std::collections::HashSet<String> = match list_task.await {
                    Ok(Ok(entries)) => entries.into_iter().map(|e| e.name).collect(),
                    Ok(Err(e)) => {
                        tracing::error!("Failed to list remote directory: {}", e);
                        let error_msg = t!("Error.read_dir_failed", error = e).to_string();
                        let _ = view.update_in(cx, |_this, window, cx| {
                            window.push_notification(Notification::error(error_msg.clone()), cx);
                        });
                        return;
                    }
                    Err(e) => {
                        tracing::error!("Task error: {}", e);
                        let error_msg = t!("Error.read_dir_failed", error = e).to_string();
                        let _ = view.update_in(cx, |_this, window, cx| {
                            window.push_notification(Notification::error(error_msg.clone()), cx);
                        });
                        return;
                    }
                };

                let _ = view.update_in(cx, |this, window, cx| {
                    let mut pending_transfers: Vec<PendingTransfer> = Vec::new();
                    let mut has_conflict = false;

                    for entry in &selected_entries {
                        let conflict = remote_names.contains(&entry.name);
                        if conflict {
                            has_conflict = true;
                        }

                        pending_transfers.push(PendingTransfer {
                            name: entry.name.clone(),
                            local_path: local_path.join(&entry.name),
                            remote_path: join_remote_path(&remote_path, &entry.name),
                            is_dir: entry.is_dir,
                            has_conflict: conflict,
                        });
                    }

                    if pending_transfers.is_empty() {
                        return;
                    }

                    if has_conflict {
                        let conflict_names: Vec<String> = pending_transfers
                            .iter()
                            .filter(|t| t.has_conflict)
                            .map(|t| t.name.clone())
                            .collect();

                        this.show_conflict_dialog(
                            conflict_names,
                            pending_transfers,
                            true,
                            remote_names,
                            window,
                            cx,
                        );
                    } else {
                        this.execute_uploads(pending_transfers, cx);
                    }
                });
            })
            .detach();
    }

    /// 将指定的本地路径上传到远程目录
    /// 用于文件选择器选择后的上传
    pub fn upload_paths_to_remote(
        &mut self,
        paths: Vec<PathBuf>,
        remote_base_path: String,
        client: Arc<Mutex<RusshSftpClient>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() {
            return;
        }

        let view = cx.entity().clone();

        // 先列出远程目录内容，检查冲突
        let list_task = Tokio::spawn(cx, {
            let client = client.clone();
            let remote_path = remote_base_path.clone();
            async move {
                let mut client_guard = client.lock().await;
                client_guard.list_dir(&remote_path).await
            }
        });

        window
            .spawn(cx, async move |cx| {
                let remote_names: std::collections::HashSet<String> = match list_task.await {
                    Ok(Ok(entries)) => entries.into_iter().map(|e| e.name).collect(),
                    Ok(Err(e)) => {
                        tracing::error!("Failed to list remote directory: {}", e);
                        let error_msg = t!("Error.read_dir_failed", error = e).to_string();
                        let _ = view.update_in(cx, |_this, window, cx| {
                            window.push_notification(Notification::error(error_msg.clone()), cx);
                        });
                        return;
                    }
                    Err(e) => {
                        tracing::error!("Task error: {}", e);
                        let error_msg = t!("Error.read_dir_failed", error = e).to_string();
                        let _ = view.update_in(cx, |_this, window, cx| {
                            window.push_notification(Notification::error(error_msg.clone()), cx);
                        });
                        return;
                    }
                };

                let _ = view.update_in(cx, |this, window, cx| {
                    let mut pending_transfers: Vec<PendingTransfer> = Vec::new();
                    let mut has_conflict = false;

                    for path in &paths {
                        let name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_else(|| "unknown".to_string());

                        let is_dir = path.is_dir();
                        let conflict = remote_names.contains(&name);
                        if conflict {
                            has_conflict = true;
                        }

                        pending_transfers.push(PendingTransfer {
                            name: name.clone(),
                            local_path: path.clone(),
                            remote_path: join_remote_path(&remote_base_path, &name),
                            is_dir,
                            has_conflict: conflict,
                        });
                    }

                    if pending_transfers.is_empty() {
                        return;
                    }

                    if has_conflict {
                        let conflict_names: Vec<String> = pending_transfers
                            .iter()
                            .filter(|t| t.has_conflict)
                            .map(|t| t.name.clone())
                            .collect();

                        this.show_conflict_dialog(
                            conflict_names,
                            pending_transfers,
                            true,
                            remote_names,
                            window,
                            cx,
                        );
                    } else {
                        this.execute_uploads(pending_transfers, cx);
                    }
                });
            })
            .detach();
    }

    fn show_conflict_dialog(
        &mut self,
        conflict_names: Vec<String>,
        pending_transfers: Vec<PendingTransfer>,
        is_upload: bool,
        existing_names: std::collections::HashSet<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.entity().clone();
        let conflict_count = conflict_names.len();
        let conflict_list = if conflict_count <= 3 {
            conflict_names.join(", ")
        } else {
            t!(
                "Conflict.n_files",
                name = conflict_names[..3].join(", "),
                count = conflict_count
            )
            .to_string()
        };

        // 检查是否有文件夹冲突（合并选项只对文件夹有意义）
        let has_dir_conflict = pending_transfers.iter().any(|t| t.has_conflict && t.is_dir);

        window.open_dialog(cx, move |dialog, _window, cx| {
            let view_overwrite = view.clone();
            let view_keep = view.clone();
            let view_skip = view.clone();
            let view_merge = view.clone();

            let transfers_overwrite = pending_transfers.clone();
            let transfers_keep = pending_transfers.clone();
            let transfers_skip = pending_transfers.clone();
            let transfers_merge = pending_transfers.clone();

            let existing_names_keep = existing_names.clone();

            dialog
                .title(t!("Dialog.file_conflict").to_string())
                .w(px(450.))
                .child(
                    v_flex()
                        .gap_2()
                        .child(t!("Conflict.files_exist").to_string())
                        .child(
                            div()
                                .p_2()
                                .bg(cx.theme().secondary)
                                .rounded_md()
                                .text_sm()
                                .child(conflict_list.clone()),
                        )
                        .child(t!("Conflict.choose_action").to_string()),
                )
                .footer(move |_, _, _window, _cx| {
                    let mut buttons: Vec<gpui::AnyElement> = vec![
                        Button::new("skip")
                            .label(t!("Conflict.skip").to_string())
                            .ghost()
                            .on_click({
                                let view = view_skip.clone();
                                let transfers = transfers_skip.clone();
                                move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let transfers: Vec<_> = transfers
                                        .iter()
                                        .filter(|t| !t.has_conflict)
                                        .cloned()
                                        .collect();
                                    if !transfers.is_empty() {
                                        view.update(cx, |this, cx| {
                                            if is_upload {
                                                this.execute_uploads(transfers, cx);
                                            } else {
                                                this.execute_downloads(transfers, cx);
                                            }
                                        });
                                    }
                                }
                            })
                            .into_any_element(),
                        Button::new("keep_both")
                            .label(t!("Conflict.keep_both").to_string())
                            .ghost()
                            .on_click({
                                let view = view_keep.clone();
                                let transfers = transfers_keep.clone();
                                let existing = existing_names_keep.clone();
                                move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let transfers = rename_conflicting_transfers(
                                        transfers.clone(),
                                        is_upload,
                                        existing.clone(),
                                    );
                                    view.update(cx, |this, cx| {
                                        if is_upload {
                                            this.execute_uploads(transfers, cx);
                                        } else {
                                            this.execute_downloads(transfers, cx);
                                        }
                                    });
                                }
                            })
                            .into_any_element(),
                    ];

                    // 如果有文件夹冲突且是上传操作，添加"合并"按钮
                    if has_dir_conflict && is_upload {
                        buttons.push(
                            Button::new("merge")
                                .label(t!("Conflict.merge").to_string())
                                .ghost()
                                .on_click({
                                    let view = view_merge.clone();
                                    let transfers = transfers_merge.clone();
                                    move |_, window, cx| {
                                        window.close_dialog(cx);
                                        // 合并逻辑：
                                        // - 冲突的文件夹：直接上传（会自动合并内容）
                                        // - 冲突的文件：跳过（不覆盖）
                                        // - 非冲突项：正常上传
                                        let transfers: Vec<_> = transfers
                                            .iter()
                                            .filter(|t| !t.has_conflict || t.is_dir)
                                            .cloned()
                                            .collect();
                                        if !transfers.is_empty() {
                                            view.update(cx, |this, cx| {
                                                this.execute_uploads(transfers, cx);
                                            });
                                        }
                                    }
                                })
                                .into_any_element(),
                        );
                    }

                    buttons.push(
                        Button::new("overwrite")
                            .label(t!("Conflict.overwrite").to_string())
                            .primary()
                            .on_click({
                                let view = view_overwrite.clone();
                                let transfers = transfers_overwrite.clone();
                                move |_, window, cx| {
                                    window.close_dialog(cx);
                                    view.update(cx, |this, cx| {
                                        if is_upload {
                                            this.execute_uploads(transfers.clone(), cx);
                                        } else {
                                            this.execute_downloads(transfers.clone(), cx);
                                        }
                                    });
                                }
                            })
                            .into_any_element(),
                    );

                    buttons
                })
                .overlay_closable(false)
                .close_button(true)
        });
    }

    fn schedule_transfers(&mut self, cx: &mut Context<Self>) {
        let startable = self.transfer_queue.next_startable();
        if startable.is_empty() {
            return;
        }

        for task in startable {
            self.start_transfer_task(task, cx);
        }

        self.start_progress_refresh(cx);
        cx.notify();
    }

    fn start_transfer_task(&mut self, task: TransferTask, cx: &mut Context<Self>) {
        match task.operation {
            TransferOperation::Upload {
                local_path,
                remote_path,
                is_dir,
                remote_dir,
            } => {
                self.start_upload_task(
                    task.id,
                    local_path,
                    remote_path,
                    is_dir,
                    remote_dir,
                    task.shared_progress,
                    cx,
                );
            }
            TransferOperation::Download {
                remote_path,
                local_path,
                is_dir,
                local_dir,
            } => {
                self.start_download_task(
                    task.id,
                    remote_path,
                    local_path,
                    is_dir,
                    local_dir,
                    task.shared_progress,
                    cx,
                );
            }
            TransferOperation::DeleteLocal { entries, local_dir } => {
                self.start_local_delete_task(task.id, entries, local_dir, task.shared_progress, cx);
            }
            TransferOperation::DeleteRemote {
                entries,
                remote_dir,
            } => {
                self.start_remote_delete_task(
                    task.id,
                    entries,
                    remote_dir,
                    task.shared_progress,
                    cx,
                );
            }
        }
    }

    fn start_upload_task(
        &mut self,
        task_id: usize,
        local_path: PathBuf,
        remote_path: String,
        is_dir: bool,
        remote_dir: String,
        shared_progress: Arc<SharedProgress>,
        cx: &mut Context<Self>,
    ) {
        let pool = self.transfer_client_pool.clone();
        let cancelled = shared_progress.cancelled.clone();
        let progress_for_callback = shared_progress.clone();
        let remote_dir_for_result = remote_dir.clone();

        if is_dir {
            shared_progress.scanning.store(true, Ordering::Relaxed);
            shared_progress.transferred.store(0, Ordering::Relaxed);
            shared_progress.total.store(0, Ordering::Relaxed);
            shared_progress.speed.store(0, Ordering::Relaxed);
        } else {
            shared_progress.scanning.store(false, Ordering::Relaxed);
        }

        let upload_task = Tokio::spawn(cx, async move {
            let client = acquire_transfer_client(pool.clone()).await?;
            let upload_result = {
                let mut client_guard = client.lock().await;
                if is_dir {
                    client_guard
                        .upload_dir_with_progress(
                            local_path.to_string_lossy().as_ref(),
                            &remote_path,
                            cancelled.clone(),
                            progress_for_callback.dir_callback(),
                        )
                        .await
                } else {
                    client_guard
                        .upload_with_progress(
                            local_path.to_string_lossy().as_ref(),
                            &remote_path,
                            cancelled.clone(),
                            progress_for_callback.file_callback(),
                        )
                        .await
                }
            };

            let entries_option = if upload_result.is_ok() {
                let mut client_guard = client.lock().await;
                client_guard.list_dir(&remote_dir).await.ok()
            } else {
                None
            };

            release_transfer_client(pool, client).await;
            Ok::<_, anyhow::Error>((upload_result, entries_option))
        });

        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let (upload_result, entries_option) = match upload_task.await {
                Ok(Ok((upload_result, entries_option))) => (upload_result, entries_option),
                Ok(Err(error)) => (Err(error), None),
                Err(error) => (Err(anyhow::Error::new(error)), None),
            };

            let should_refresh = upload_result.is_ok();

            let _ = this.update(cx, |this, cx| {
                this.update_task_state_from_result(task_id, upload_result, cx);
                this.schedule_transfers(cx);
                cx.notify();
            });

            if !should_refresh {
                return;
            }

            let _ = this.update(cx, |this, cx| {
                if !should_apply_remote_listing(&this.remote_current_path, &remote_dir_for_result) {
                    return;
                }

                let Some(entries) = entries_option else {
                    return;
                };

                let mut sorted_entries = entries;
                sorted_entries.sort_by(|a, b| {
                    if a.is_dir == b.is_dir {
                        a.name.to_lowercase().cmp(&b.name.to_lowercase())
                    } else if a.is_dir {
                        std::cmp::Ordering::Less
                    } else {
                        std::cmp::Ordering::Greater
                    }
                });
                let items: Vec<FileItem> = sorted_entries
                    .into_iter()
                    .map(|e| FileItem {
                        name: e.name,
                        size: e.size,
                        modified: e.modified,
                        is_dir: e.is_dir,
                        permissions: format_permissions(e.permissions, e.is_dir),
                    })
                    .collect();

                this.remote_panel.update(cx, |panel, cx| {
                    panel.set_items(items, cx);
                });
            });
        })
        .detach();
    }

    fn start_download_task(
        &mut self,
        task_id: usize,
        remote_path: String,
        local_path: PathBuf,
        is_dir: bool,
        local_dir: PathBuf,
        shared_progress: Arc<SharedProgress>,
        cx: &mut Context<Self>,
    ) {
        let pool = self.transfer_client_pool.clone();
        let local_panel = self.local_panel.clone();
        let cancelled = shared_progress.cancelled.clone();
        let progress_for_callback = shared_progress.clone();

        if is_dir {
            shared_progress.scanning.store(true, Ordering::Relaxed);
            shared_progress.transferred.store(0, Ordering::Relaxed);
            shared_progress.total.store(0, Ordering::Relaxed);
            shared_progress.speed.store(0, Ordering::Relaxed);
        } else {
            shared_progress.scanning.store(false, Ordering::Relaxed);
        }

        let download_task = Tokio::spawn(cx, async move {
            let client = acquire_transfer_client(pool.clone()).await?;
            let download_result = {
                let mut client_guard = client.lock().await;
                if is_dir {
                    client_guard
                        .download_dir_with_progress(
                            &remote_path,
                            local_path.to_string_lossy().as_ref(),
                            cancelled.clone(),
                            progress_for_callback.dir_callback(),
                        )
                        .await
                } else {
                    client_guard
                        .download_with_progress(
                            &remote_path,
                            local_path.to_string_lossy().as_ref(),
                            cancelled.clone(),
                            progress_for_callback.file_callback(),
                        )
                        .await
                }
            };

            release_transfer_client(pool, client).await;
            Ok::<_, anyhow::Error>(download_result)
        });

        cx.spawn(async move |this, cx| {
            let download_result = match download_task.await {
                Ok(Ok(result)) => result,
                Ok(Err(error)) => Err(error),
                Err(error) => Err(anyhow::Error::new(error)),
            };

            let should_refresh = download_result.is_ok();

            let _ = this.update(cx, |this, cx| {
                this.update_task_state_from_result(task_id, download_result, cx);
                this.schedule_transfers(cx);
                cx.notify();
            });

            if !should_refresh {
                return;
            }

            if let Ok(dir_entries) = std::fs::read_dir(&local_dir) {
                let mut entries = Vec::new();
                for entry in dir_entries.flatten() {
                    if let Ok(metadata) = entry.metadata() {
                        let is_dir = metadata.is_dir();
                        entries.push(LocalFileEntry {
                            name: entry.file_name().to_string_lossy().to_string(),
                            size: metadata.len(),
                            modified: metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                            is_dir,
                            permissions: format_local_permissions(&metadata, is_dir),
                        });
                    }
                }
                entries.sort_by(|a, b| {
                    if a.is_dir == b.is_dir {
                        a.name.to_lowercase().cmp(&b.name.to_lowercase())
                    } else if a.is_dir {
                        std::cmp::Ordering::Less
                    } else {
                        std::cmp::Ordering::Greater
                    }
                });
                let items: Vec<FileItem> = entries
                    .into_iter()
                    .map(|e| FileItem {
                        name: e.name,
                        size: e.size,
                        modified: e.modified,
                        is_dir: e.is_dir,
                        permissions: e.permissions,
                    })
                    .collect();
                let local_dir_for_result = local_dir.clone();
                let _ = this.update(cx, |this, cx| {
                    if !should_apply_local_listing(&this.local_current_path, &local_dir_for_result)
                    {
                        return;
                    }

                    let _ = local_panel.update(cx, |panel, cx| {
                        panel.set_items(items, cx);
                    });
                });
            }
        })
        .detach();
    }

    fn start_local_delete_task(
        &mut self,
        task_id: usize,
        entries: Vec<FileItem>,
        local_dir: PathBuf,
        shared_progress: Arc<SharedProgress>,
        cx: &mut Context<Self>,
    ) {
        let progress_for_task = shared_progress.clone();
        let cancelled = shared_progress.cancelled.clone();
        let view = cx.entity().clone();

        let task = Tokio::spawn(cx, async move {
            let mut delete_errors: Vec<String> = Vec::new();

            for (idx, entry) in entries.iter().enumerate() {
                if cancelled.load(Ordering::Relaxed) {
                    return Err(anyhow::Error::from(TransferCancelled));
                }

                let path = local_dir.join(&entry.name);

                if let Ok(mut guard) = progress_for_task.current_file.write() {
                    *guard = Some(entry.name.clone());
                }
                progress_for_task
                    .current_file_transferred
                    .store(0, Ordering::Relaxed);
                progress_for_task
                    .current_file_total
                    .store(1, Ordering::Relaxed);

                let result = if entry.is_dir {
                    std::fs::remove_dir_all(&path)
                } else {
                    std::fs::remove_file(&path)
                };

                if let Err(error) = result {
                    tracing::error!("Failed to delete {}: {}", path.display(), error);
                    delete_errors.push(format!("{}: {}", entry.name, error));
                }

                progress_for_task
                    .transferred
                    .store((idx + 1) as u64, Ordering::Relaxed);
                progress_for_task
                    .current_file_transferred
                    .store(1, Ordering::Relaxed);
            }

            Ok::<_, anyhow::Error>(delete_errors)
        });

        cx.spawn(async move |_this, cx| {
            let delete_result = match task.await {
                Ok(Ok(errors)) => Ok(errors),
                Ok(Err(error)) => Err(error),
                Err(error) => Err(anyhow::Error::new(error)),
            };

            let _ = view.update(cx, |this, cx| {
                match delete_result {
                    Ok(errors) => {
                        if let Some(task) = this
                            .transfer_queue
                            .tasks
                            .iter_mut()
                            .find(|task| task.id == task_id)
                        {
                            task.state = if errors.is_empty() {
                                TransferTaskState::Completed
                            } else {
                                TransferTaskState::Failed
                            };
                        }

                        if !errors.is_empty() {
                            let error_msg = if errors.len() == 1 {
                                t!("Error.delete_failed", error = errors[0]).to_string()
                            } else {
                                t!("Error.delete_n_failed", count = errors.len()).to_string()
                            };
                            this.push_notification(Notification::error(error_msg), cx);
                        }
                    }
                    Err(error) => {
                        this.update_task_state_from_result(task_id, Err(error), cx);
                    }
                }

                this.refresh_local_dir(cx);
                this.schedule_transfers(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn start_remote_delete_task(
        &mut self,
        task_id: usize,
        entries: Vec<FileItem>,
        remote_dir: String,
        shared_progress: Arc<SharedProgress>,
        cx: &mut Context<Self>,
    ) {
        let pool = self.transfer_client_pool.clone();
        let progress_for_task = shared_progress.clone();
        let cancelled = shared_progress.cancelled.clone();
        let view = cx.entity().clone();

        let task = Tokio::spawn(cx, async move {
            let client = acquire_transfer_client(pool.clone()).await?;
            let mut delete_errors: Vec<String> = Vec::new();

            for entry in entries.iter() {
                if cancelled.load(Ordering::Relaxed) {
                    release_transfer_client(pool, client).await;
                    return Err(anyhow::Error::from(TransferCancelled));
                }

                let path = join_remote_path(&remote_dir, &entry.name);
                let result = if entry.is_dir {
                    progress_for_task.scanning.store(true, Ordering::Relaxed);
                    progress_for_task.transferred.store(0, Ordering::Relaxed);
                    progress_for_task.total.store(0, Ordering::Relaxed);
                    progress_for_task
                        .current_file_transferred
                        .store(0, Ordering::Relaxed);
                    progress_for_task
                        .current_file_total
                        .store(0, Ordering::Relaxed);
                    if let Ok(mut guard) = progress_for_task.current_file.write() {
                        *guard = None;
                    }
                    let mut client_guard = client.lock().await;
                    client_guard
                        .delete_recursive(
                            &path,
                            cancelled.clone(),
                            progress_for_task.dir_callback(),
                        )
                        .await
                } else {
                    progress_for_task.scanning.store(false, Ordering::Relaxed);
                    if let Ok(mut guard) = progress_for_task.current_file.write() {
                        *guard = Some(entry.name.clone());
                    }
                    progress_for_task
                        .current_file_transferred
                        .store(0, Ordering::Relaxed);
                    progress_for_task
                        .current_file_total
                        .store(1, Ordering::Relaxed);

                    let mut client_guard = client.lock().await;
                    let result = client_guard.delete(&path, false).await;

                    progress_for_task
                        .transferred
                        .fetch_add(1, Ordering::Relaxed);
                    progress_for_task
                        .current_file_transferred
                        .store(1, Ordering::Relaxed);

                    result
                };

                if let Err(error) = result {
                    if error.downcast_ref::<TransferCancelled>().is_some() {
                        release_transfer_client(pool, client).await;
                        return Err(error);
                    }

                    tracing::error!("Failed to delete {}: {}", path, error);
                    delete_errors.push(format!("{}: {}", entry.name, error));
                }
            }

            release_transfer_client(pool, client).await;
            Ok::<_, anyhow::Error>(delete_errors)
        });

        cx.spawn(async move |_this, cx| {
            let delete_result = match task.await {
                Ok(Ok(result)) => Ok(result),
                Ok(Err(error)) => Err(error),
                Err(error) => Err(anyhow::Error::new(error)),
            };

            let _ = view.update(cx, |this, cx| {
                let mut should_refresh = true;
                match delete_result {
                    Ok(delete_errors) => {
                        if let Some(task) = this
                            .transfer_queue
                            .tasks
                            .iter_mut()
                            .find(|task| task.id == task_id)
                        {
                            task.state = if delete_errors.is_empty() {
                                TransferTaskState::Completed
                            } else {
                                TransferTaskState::Failed
                            };
                        }

                        if !delete_errors.is_empty() {
                            let error_msg = if delete_errors.len() == 1 {
                                t!("Error.delete_failed", error = delete_errors[0]).to_string()
                            } else {
                                t!("Error.delete_n_failed", count = delete_errors.len()).to_string()
                            };
                            this.push_notification(Notification::error(error_msg), cx);
                        }
                    }
                    Err(error) => {
                        if Self::is_transfer_cancelled(&error) {
                            should_refresh = false;
                        }
                        this.update_task_state_from_result(task_id, Err(error), cx);
                    }
                }

                if should_refresh {
                    this.refresh_remote_dir(cx);
                }
                this.schedule_transfers(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn update_task_state_from_result(
        &mut self,
        task_id: usize,
        result: Result<(), anyhow::Error>,
        cx: &mut Context<Self>,
    ) {
        let mut refresh_operation: Option<TransferOperation> = None;
        if let Some(task) = self
            .transfer_queue
            .tasks
            .iter_mut()
            .find(|task| task.id == task_id)
        {
            task.shared_progress
                .scanning
                .store(false, Ordering::Relaxed);
            match result {
                Ok(_) => {
                    task.state = TransferTaskState::Completed;
                    task.error = None;
                }
                Err(error) => {
                    if Self::is_transfer_cancelled(&error) {
                        task.state = TransferTaskState::Cancelled;
                        task.error = None;
                        refresh_operation = Some(task.operation.clone());
                    } else {
                        task.state = TransferTaskState::Failed;
                        task.error = Some(error.to_string());
                    }
                }
            }
        }

        if let Some(operation) = refresh_operation {
            self.refresh_panel_for_operation(&operation, cx);
        }
    }

    fn refresh_panel_for_operation(
        &mut self,
        operation: &TransferOperation,
        cx: &mut Context<Self>,
    ) {
        match operation {
            TransferOperation::Upload { .. } | TransferOperation::DeleteRemote { .. } => {
                self.refresh_remote_dir(cx);
            }
            TransferOperation::Download { .. } | TransferOperation::DeleteLocal { .. } => {
                self.refresh_local_dir(cx);
            }
        }
    }

    fn is_transfer_cancelled(error: &anyhow::Error) -> bool {
        error.downcast_ref::<TransferCancelled>().is_some()
    }

    fn execute_uploads(&mut self, transfers: Vec<PendingTransfer>, cx: &mut Context<Self>) {
        for transfer in transfers {
            let task_id = self.next_task_id;
            self.next_task_id += 1;

            let shared_progress = Arc::new(SharedProgress {
                transferred: AtomicU64::new(0),
                total: AtomicU64::new(0),
                speed: AtomicU64::new(0),
                cancelled: Arc::new(AtomicBool::new(false)),
                scanning: AtomicBool::new(false),
                current_file: std::sync::RwLock::new(None),
                current_file_transferred: AtomicU64::new(0),
                current_file_total: AtomicU64::new(0),
            });

            let remote_dir = if let Some(pos) = transfer.remote_path.rfind('/') {
                let dir = &transfer.remote_path[..pos];
                if dir.is_empty() {
                    "/".to_string()
                } else {
                    dir.to_string()
                }
            } else {
                ".".to_string()
            };

            self.transfer_queue.enqueue(TransferTask {
                id: task_id,
                operation: TransferOperation::Upload {
                    local_path: transfer.local_path,
                    remote_path: transfer.remote_path,
                    is_dir: transfer.is_dir,
                    remote_dir,
                },
                state: TransferTaskState::Pending,
                shared_progress,
                error: None,
            });
        }

        self.schedule_transfers(cx);
    }

    fn start_progress_refresh(&mut self, cx: &mut Context<Self>) {
        if self.progress_refresh_task.is_some() {
            // 即使任务已存在，也立即刷新一次
            cx.notify();
            return;
        }

        self.progress_refresh_task = Some(cx.spawn(async move |this, cx| {
            loop {
                // 先刷新，再等待
                let should_continue = this
                    .update(cx, |this, cx| {
                        let has_active = this.transfer_queue.has_active();

                        if has_active {
                            cx.notify();
                            true
                        } else {
                            this.progress_refresh_task = None;
                            false
                        }
                    })
                    .unwrap_or(false);

                if !should_continue {
                    break;
                }

                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
            }
        }));
    }

    fn cancel_transfer(&mut self, task_id: usize, cx: &mut Context<Self>) {
        let mut refresh_operation: Option<TransferOperation> = None;
        if let Some(task) = self
            .transfer_queue
            .tasks
            .iter_mut()
            .find(|t| t.id == task_id)
        {
            match task.state {
                TransferTaskState::Pending => {
                    task.state = TransferTaskState::Cancelled;
                    task.error = None;
                    refresh_operation = Some(task.operation.clone());
                }
                TransferTaskState::Running => {
                    task.shared_progress
                        .cancelled
                        .store(true, Ordering::Relaxed);
                }
                TransferTaskState::Completed
                | TransferTaskState::Failed
                | TransferTaskState::Cancelled => {}
            }
        }
        if let Some(operation) = refresh_operation {
            self.refresh_panel_for_operation(&operation, cx);
        }
        self.schedule_transfers(cx);
        cx.notify();
    }

    fn cancel_all_transfers(&mut self) {
        self.transfer_queue.pending.clear();
        for task in &mut self.transfer_queue.tasks {
            match task.state {
                TransferTaskState::Pending => {
                    task.state = TransferTaskState::Cancelled;
                    task.error = None;
                }
                TransferTaskState::Running => {
                    task.shared_progress
                        .cancelled
                        .store(true, Ordering::Relaxed);
                }
                TransferTaskState::Completed
                | TransferTaskState::Failed
                | TransferTaskState::Cancelled => {}
            }
        }
    }

    fn push_notification(&self, notification: Notification, cx: &mut Context<Self>) {
        if let Some(window) = cx.active_window() {
            if let Err(error) = window.update(cx, |_, window, cx| {
                window.push_notification(notification, cx);
            }) {
                tracing::error!("Failed to push notification: {}", error);
            }
        }
    }

    fn download_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sftp_client.is_none() {
            return;
        };

        let selected_entries = self.remote_panel.read(cx).selected_items(cx);
        if selected_entries.is_empty() {
            return;
        }

        let local_path = self.local_current_path.clone();
        let remote_path = self.remote_current_path.clone();

        let local_names: std::collections::HashSet<String> = match std::fs::read_dir(&local_path) {
            Ok(entries) => entries
                .flatten()
                .map(|e| e.file_name().to_string_lossy().to_string())
                .collect(),
            Err(e) => {
                window.push_notification(
                    Notification::error(t!("Error.read_dir_failed", error = e)),
                    cx,
                );
                return;
            }
        };

        let mut pending_transfers: Vec<PendingTransfer> = Vec::new();
        let mut has_conflict = false;

        for entry in &selected_entries {
            if !is_safe_local_child_name(&entry.name) {
                window.push_notification(
                    Notification::error(format!("拒绝不安全的远端文件名: {}", entry.name)),
                    cx,
                );
                return;
            }
            let conflict = local_names.contains(&entry.name);
            if conflict {
                has_conflict = true;
            }

            pending_transfers.push(PendingTransfer {
                name: entry.name.clone(),
                local_path: local_path.join(&entry.name),
                remote_path: join_remote_path(&remote_path, &entry.name),
                is_dir: entry.is_dir,
                has_conflict: conflict,
            });
        }

        if pending_transfers.is_empty() {
            return;
        }

        if has_conflict {
            let conflict_names: Vec<String> = pending_transfers
                .iter()
                .filter(|t| t.has_conflict)
                .map(|t| t.name.clone())
                .collect();

            self.show_conflict_dialog(
                conflict_names,
                pending_transfers,
                false,
                local_names,
                window,
                cx,
            );
        } else {
            self.execute_downloads(pending_transfers, cx);
        }
    }

    fn execute_downloads(&mut self, transfers: Vec<PendingTransfer>, cx: &mut Context<Self>) {
        tracing::info!("execute_downloads: {} transfers", transfers.len());

        for transfer in transfers {
            tracing::info!(
                "execute_downloads: starting download for {:?}",
                transfer.name
            );
            let task_id = self.next_task_id;
            self.next_task_id += 1;

            let shared_progress = Arc::new(SharedProgress {
                transferred: AtomicU64::new(0),
                total: AtomicU64::new(0),
                speed: AtomicU64::new(0),
                cancelled: Arc::new(AtomicBool::new(false)),
                scanning: AtomicBool::new(false),
                current_file: std::sync::RwLock::new(None),
                current_file_transferred: AtomicU64::new(0),
                current_file_total: AtomicU64::new(0),
            });

            let local_dir = transfer
                .local_path
                .parent()
                .map(|path| path.to_path_buf())
                .unwrap_or_else(|| PathBuf::from("."));

            self.transfer_queue.enqueue(TransferTask {
                id: task_id,
                operation: TransferOperation::Download {
                    remote_path: transfer.remote_path,
                    local_path: transfer.local_path,
                    is_dir: transfer.is_dir,
                    local_dir,
                },
                state: TransferTaskState::Pending,
                shared_progress,
                error: None,
            });
        }

        self.schedule_transfers(cx);
    }

    fn delete_local_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected_entries = self.local_panel.read(cx).selected_items(cx);

        if selected_entries.is_empty() {
            return;
        }

        let local_path = self.local_current_path.clone();
        let view = cx.entity().downgrade();

        // 构建确认信息
        let file_count = selected_entries.iter().filter(|e| !e.is_dir).count();
        let dir_count = selected_entries.iter().filter(|e| e.is_dir).count();
        let confirm_msg = match (file_count, dir_count) {
            (0, 1) => t!("Delete.confirm_folder").to_string(),
            (0, d) => t!("Delete.confirm_folders", count = d).to_string(),
            (1, 0) => t!("Delete.confirm_file").to_string(),
            (f, 0) => t!("Delete.confirm_files", count = f).to_string(),
            (f, d) => t!("Delete.confirm_mixed", files = f, dirs = d).to_string(),
        };

        let file_list: String = selected_entries
            .iter()
            .take(5)
            .map(|e| {
                if e.is_dir {
                    format!("📁 {}", e.name)
                } else {
                    format!("📄 {}", e.name)
                }
            })
            .collect::<Vec<_>>()
            .join("\n");

        let file_list = if selected_entries.len() > 5 {
            format!(
                "{}\n{}",
                file_list,
                t!("Delete.and_more", count = selected_entries.len() - 5)
            )
        } else {
            file_list
        };

        window.open_dialog(cx, move |dialog, _window, cx| {
            let view_confirm = view.clone();
            let entries_confirm = selected_entries.clone();
            let local_path_confirm = local_path.clone();

            dialog
                .title(t!("Dialog.confirm_delete").to_string())
                .w(px(400.))
                .child(
                    v_flex().gap_2().child(confirm_msg.clone()).child(
                        div()
                            .p_2()
                            .bg(cx.theme().secondary)
                            .rounded_md()
                            .text_sm()
                            .overflow_hidden()
                            .child(file_list.clone()),
                    ),
                )
                .confirm()
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(t!("Common.delete").to_string())
                        .cancel_text(t!("Common.cancel").to_string()),
                )
                .on_ok(move |_, window, cx| {
                    window.close_dialog(cx);

                    let _ = view_confirm.update(cx, |this, cx| {
                        this.execute_local_delete(
                            entries_confirm.clone(),
                            local_path_confirm.clone(),
                            window,
                            cx,
                        );
                    });
                    true
                })
        });
    }

    fn execute_local_delete(
        &mut self,
        entries: Vec<FileItem>,
        local_path: PathBuf,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let first_file = entries.first().map(|e| e.name.clone());

        let shared_progress = Arc::new(SharedProgress {
            transferred: AtomicU64::new(0),
            total: AtomicU64::new(entries.len() as u64),
            speed: AtomicU64::new(0),
            cancelled: Arc::new(AtomicBool::new(false)),
            scanning: AtomicBool::new(false),
            current_file: std::sync::RwLock::new(first_file),
            current_file_transferred: AtomicU64::new(0),
            current_file_total: AtomicU64::new(1),
        });

        let task_id = self.next_task_id;
        self.next_task_id += 1;

        self.transfer_queue.enqueue(TransferTask {
            id: task_id,
            operation: TransferOperation::DeleteLocal {
                entries,
                local_dir: local_path,
            },
            state: TransferTaskState::Pending,
            shared_progress,
            error: None,
        });

        self.schedule_transfers(cx);
    }

    fn delete_remote_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sftp_client.is_none() {
            return;
        };

        let selected_entries = self.remote_panel.read(cx).selected_items(cx);

        if selected_entries.is_empty() {
            return;
        }

        let remote_path = self.remote_current_path.clone();
        let view = cx.entity().downgrade();

        // 构建确认信息
        let file_count = selected_entries.iter().filter(|e| !e.is_dir).count();
        let dir_count = selected_entries.iter().filter(|e| e.is_dir).count();
        let confirm_msg = match (file_count, dir_count) {
            (0, 1) => t!("Delete.confirm_folder").to_string(),
            (0, d) => t!("Delete.confirm_folders", count = d).to_string(),
            (1, 0) => t!("Delete.confirm_file").to_string(),
            (f, 0) => t!("Delete.confirm_files", count = f).to_string(),
            (f, d) => t!("Delete.confirm_mixed", files = f, dirs = d).to_string(),
        };

        let file_list: String = selected_entries
            .iter()
            .take(5)
            .map(|e| {
                if e.is_dir {
                    format!("📁 {}", e.name)
                } else {
                    format!("📄 {}", e.name)
                }
            })
            .collect::<Vec<_>>()
            .join("\n");

        let file_list = if selected_entries.len() > 5 {
            format!(
                "{}\n{}",
                file_list,
                t!("Delete.and_more", count = selected_entries.len() - 5)
            )
        } else {
            file_list
        };

        window.open_dialog(cx, move |dialog, _window, cx| {
            let view_confirm = view.clone();
            let entries_confirm = selected_entries.clone();
            let remote_path_confirm = remote_path.clone();

            dialog
                .title(t!("Dialog.confirm_delete").to_string())
                .w(px(400.))
                .child(
                    v_flex().gap_2().child(confirm_msg.clone()).child(
                        div()
                            .p_2()
                            .bg(cx.theme().secondary)
                            .rounded_md()
                            .text_sm()
                            .overflow_hidden()
                            .child(file_list.clone()),
                    ),
                )
                .confirm()
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(t!("Common.delete").to_string())
                        .cancel_text(t!("Common.cancel").to_string()),
                )
                .on_ok(move |_, window, cx| {
                    window.close_dialog(cx);

                    let _ = view_confirm.update(cx, |this, cx| {
                        this.execute_remote_delete(
                            entries_confirm.clone(),
                            remote_path_confirm.clone(),
                            window,
                            cx,
                        );
                    });
                    true
                })
        });
    }

    fn execute_remote_delete(
        &mut self,
        entries: Vec<FileItem>,
        remote_path: String,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let first_file = entries.first().map(|e| e.name.clone());

        let shared_progress = Arc::new(SharedProgress {
            transferred: AtomicU64::new(0),
            total: AtomicU64::new(entries.len() as u64),
            speed: AtomicU64::new(0),
            cancelled: Arc::new(AtomicBool::new(false)),
            scanning: AtomicBool::new(false),
            current_file: std::sync::RwLock::new(first_file),
            current_file_transferred: AtomicU64::new(0),
            current_file_total: AtomicU64::new(1),
        });

        let task_id = self.next_task_id;
        self.next_task_id += 1;

        self.transfer_queue.enqueue(TransferTask {
            id: task_id,
            operation: TransferOperation::DeleteRemote {
                entries,
                remote_dir: remote_path,
            },
            state: TransferTaskState::Pending,
            shared_progress,
            error: None,
        });

        self.schedule_transfers(cx);
    }

    fn show_new_folder_dialog(
        &mut self,
        side: PanelSide,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder(t!("Placeholder.filename")));
        let view = cx.entity().downgrade();

        // 在打开对话框前设置焦点，避免闪烁
        input.update(cx, |state, cx| {
            state.focus(window, cx);
        });

        window.open_dialog(cx, move |dialog, _window, _cx| {
            let side = side;
            let view_clone = view.clone();
            let input_for_callback = input.clone();

            dialog
                .title(t!("File.new_folder").to_string())
                .w(px(360.))
                .child(Input::new(&input))
                .confirm()
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(t!("Common.create").to_string())
                        .cancel_text(t!("Common.cancel").to_string()),
                )
                .on_ok(move |_, window, cx| {
                    let folder_name = input_for_callback.read(cx).text().to_string();
                    if folder_name.is_empty() {
                        return false;
                    }
                    if !is_valid_entry_name(&folder_name) {
                        window.push_notification(Notification::error(t!("Error.invalid_name")), cx);
                        return false;
                    }

                    let _ = view_clone.update(cx, |this, cx| match side {
                        PanelSide::Local => {
                            let path = this.local_current_path.join(&folder_name);
                            if let Err(e) = std::fs::create_dir(&path) {
                                tracing::error!(
                                    "Failed to create folder {}: {}",
                                    path.display(),
                                    e
                                );
                                window.push_notification(
                                    Notification::error(t!(
                                        "Error.create_folder_failed",
                                        error = e
                                    )),
                                    cx,
                                );
                            } else {
                                window.close_dialog(cx);
                            }
                            this.refresh_local_dir(cx);
                        }
                        PanelSide::Remote => {
                            let Some(client) = this.sftp_client.clone() else {
                                return;
                            };

                            let remote_path =
                                join_remote_path(&this.remote_current_path, &folder_name);

                            let task = Tokio::spawn(cx, async move {
                                let mut client = client.lock().await;
                                client.mkdir(&remote_path).await
                            });

                            let view = cx.entity().clone();
                            window
                                .spawn(cx, async move |cx| match task.await {
                                    Ok(Ok(_)) => {
                                        let _ = view.update_in(cx, |this, window, cx| {
                                            window.close_dialog(cx);
                                            this.refresh_remote_dir(cx);
                                        });
                                    }
                                    Ok(Err(e)) => {
                                        tracing::error!("Failed to create remote folder: {}", e);
                                        let _ = view.update_in(cx, |_this, window, cx| {
                                            window.push_notification(
                                                Notification::error(t!(
                                                    "Error.create_folder_failed",
                                                    error = e
                                                )),
                                                cx,
                                            );
                                        });
                                    }
                                    Err(e) => {
                                        tracing::error!("Task error: {}", e);
                                        let _ = view.update_in(cx, |_this, window, cx| {
                                            window.push_notification(
                                                Notification::error(t!(
                                                    "Error.create_folder_failed",
                                                    error = e
                                                )),
                                                cx,
                                            );
                                        });
                                    }
                                })
                                .detach();
                        }
                    });
                    false
                })
        });
    }

    fn get_local_selected_count(&self, cx: &App) -> usize {
        self.local_panel.read(cx).selected_items(cx).len()
    }

    fn get_remote_selected_count(&self, cx: &App) -> usize {
        self.remote_panel.read(cx).selected_items(cx).len()
    }

    fn render_drop_overlay(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .absolute()
            .inset_0()
            .m_4()
            .border_2()
            .border_color(cx.theme().drag_border)
            .rounded_lg()
            .bg(cx.theme().drop_target)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .child(
                Icon::new(IconName::ArrowDown)
                    .size_8()
                    .text_color(cx.theme().muted_foreground),
            )
            .child(
                div()
                    .text_color(cx.theme().muted_foreground)
                    .child("Drop files here"),
            )
    }

    fn handle_local_drop(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut copy_errors: Vec<String> = Vec::new();

        for path in paths {
            let file_name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            let dest_path = self.local_current_path.join(&file_name);

            if path != dest_path {
                if let Err(e) = std::fs::copy(&path, &dest_path) {
                    tracing::error!("Failed to copy file: {}", e);
                    copy_errors.push(format!("{}: {}", file_name, e));
                }
            }
        }

        if !copy_errors.is_empty() {
            let error_msg = if copy_errors.len() == 1 {
                t!("Error.copy_failed", error = copy_errors[0]).to_string()
            } else {
                t!("Error.copy_n_failed", count = copy_errors.len()).to_string()
            };
            window.push_notification(Notification::error(error_msg), cx);
        }

        self.refresh_local_dir(cx);
    }

    fn handle_remote_drop(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.sftp_client.clone() else {
            return;
        };

        let remote_path = self.remote_current_path.clone();
        let view = cx.entity().clone();

        // 先列出远程目录内容，检查冲突
        let list_task = Tokio::spawn(cx, {
            let client = client.clone();
            let remote_path = remote_path.clone();
            async move {
                let mut client_guard = client.lock().await;
                client_guard.list_dir(&remote_path).await
            }
        });

        window
            .spawn(cx, async move |cx| {
                let remote_names: std::collections::HashSet<String> = match list_task.await {
                    Ok(Ok(entries)) => entries.into_iter().map(|e| e.name).collect(),
                    Ok(Err(e)) => {
                        tracing::error!("Failed to list remote directory: {}", e);
                        let error_msg = t!("Error.read_dir_failed", error = e).to_string();
                        let _ = view.update_in(cx, |_this, window, cx| {
                            window.push_notification(Notification::error(error_msg.clone()), cx);
                        });
                        return;
                    }
                    Err(e) => {
                        tracing::error!("Task error: {}", e);
                        let error_msg = t!("Error.read_dir_failed", error = e).to_string();
                        let _ = view.update_in(cx, |_this, window, cx| {
                            window.push_notification(Notification::error(error_msg.clone()), cx);
                        });
                        return;
                    }
                };

                let _ = view.update_in(cx, |this, window, cx| {
                    let mut pending_transfers: Vec<PendingTransfer> = Vec::new();
                    let mut has_conflict = false;

                    for path in &paths {
                        if !path.exists() {
                            continue;
                        }

                        let file_name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_default();

                        let conflict = remote_names.contains(&file_name);
                        if conflict {
                            has_conflict = true;
                        }

                        pending_transfers.push(PendingTransfer {
                            name: file_name.clone(),
                            local_path: path.clone(),
                            remote_path: join_remote_path(&remote_path, &file_name),
                            is_dir: path.is_dir(),
                            has_conflict: conflict,
                        });
                    }

                    if pending_transfers.is_empty() {
                        return;
                    }

                    if has_conflict {
                        let conflict_names: Vec<String> = pending_transfers
                            .iter()
                            .filter(|t| t.has_conflict)
                            .map(|t| t.name.clone())
                            .collect();

                        this.show_conflict_dialog(
                            conflict_names,
                            pending_transfers,
                            true,
                            remote_names,
                            window,
                            cx,
                        );
                    } else {
                        this.execute_uploads(pending_transfers, cx);
                    }
                });
            })
            .detach();
    }

    fn handle_remote_files_drop_to_local(
        &mut self,
        dragged: DraggedFileItems,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        tracing::info!("handle_remote_files_drop_to_local: {} items", dragged.len());

        if self.sftp_client.is_none() {
            tracing::warn!("handle_remote_files_drop_to_local: no sftp client");
            return;
        };

        let local_path = self.local_current_path.clone();
        let local_names: std::collections::HashSet<String> = match std::fs::read_dir(&local_path) {
            Ok(entries) => entries
                .flatten()
                .map(|e| e.file_name().to_string_lossy().to_string())
                .collect(),
            Err(e) => {
                window.push_notification(
                    Notification::error(t!("Error.read_dir_failed", error = e)),
                    cx,
                );
                return;
            }
        };

        let mut pending_transfers: Vec<PendingTransfer> = Vec::new();
        let mut has_conflict = false;

        for item in &dragged.items {
            let conflict = local_names.contains(&item.name);
            if conflict {
                has_conflict = true;
            }

            pending_transfers.push(PendingTransfer {
                name: item.name.clone(),
                local_path: local_path.join(&item.name),
                remote_path: item.full_path.clone(),
                is_dir: item.is_dir,
                has_conflict: conflict,
            });
        }

        if pending_transfers.is_empty() {
            return;
        }

        if has_conflict {
            let conflict_names: Vec<String> = pending_transfers
                .iter()
                .filter(|t| t.has_conflict)
                .map(|t| t.name.clone())
                .collect();

            self.show_conflict_dialog(
                conflict_names,
                pending_transfers,
                false,
                local_names,
                window,
                cx,
            );
        } else {
            self.execute_downloads(pending_transfers, cx);
        }
    }

    fn handle_local_files_drop_to_remote(
        &mut self,
        dragged: DraggedFileItems,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.sftp_client.clone() else {
            return;
        };

        // 收集有效的本地文件路径
        let local_files: Vec<(PathBuf, DraggedFileItem)> = dragged
            .items
            .into_iter()
            .filter_map(|item| {
                let path = PathBuf::from(&item.full_path);
                if path.exists() {
                    Some((path, item))
                } else {
                    None
                }
            })
            .collect();

        if local_files.is_empty() {
            return;
        }

        let remote_path = self.remote_current_path.clone();
        let view = cx.entity().clone();

        let list_task = Tokio::spawn(cx, {
            let client = client.clone();
            let remote_path = remote_path.clone();
            async move {
                let mut client_guard = client.lock().await;
                client_guard.list_dir(&remote_path).await
            }
        });

        window
            .spawn(cx, async move |cx| {
                let remote_names: std::collections::HashSet<String> = match list_task.await {
                    Ok(Ok(entries)) => entries.into_iter().map(|e| e.name).collect(),
                    Ok(Err(e)) => {
                        tracing::error!("Failed to list remote directory: {}", e);
                        let error_msg = t!("Error.read_dir_failed", error = e).to_string();
                        let _ = view.update_in(cx, |_this, window, cx| {
                            window.push_notification(Notification::error(error_msg.clone()), cx);
                        });
                        return;
                    }
                    Err(e) => {
                        tracing::error!("Task error: {}", e);
                        let error_msg = t!("Error.read_dir_failed", error = e).to_string();
                        let _ = view.update_in(cx, |_this, window, cx| {
                            window.push_notification(Notification::error(error_msg.clone()), cx);
                        });
                        return;
                    }
                };

                let _ = view.update_in(cx, |this, window, cx| {
                    let mut pending_transfers: Vec<PendingTransfer> = Vec::new();
                    let mut has_conflict = false;

                    for (local_file, item) in &local_files {
                        let conflict = remote_names.contains(&item.name);
                        if conflict {
                            has_conflict = true;
                        }

                        pending_transfers.push(PendingTransfer {
                            name: item.name.clone(),
                            local_path: local_file.clone(),
                            remote_path: join_remote_path(&remote_path, &item.name),
                            is_dir: item.is_dir,
                            has_conflict: conflict,
                        });
                    }

                    if pending_transfers.is_empty() {
                        return;
                    }

                    if has_conflict {
                        let conflict_names: Vec<String> = pending_transfers
                            .iter()
                            .filter(|t| t.has_conflict)
                            .map(|t| t.name.clone())
                            .collect();

                        this.show_conflict_dialog(
                            conflict_names,
                            pending_transfers,
                            true,
                            remote_names,
                            window,
                            cx,
                        );
                    } else {
                        this.execute_uploads(pending_transfers, cx);
                    }
                });
            })
            .detach();
    }

    fn render_connection_overlay(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let is_connecting = matches!(self.connection_state, ConnectionState::Connecting);
        let error_msg = match &self.connection_state {
            ConnectionState::Disconnected { error } => error.clone(),
            _ => None,
        };
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(cx.theme().overlay)
            .child(
                v_flex()
                    .gap_4()
                    .items_center()
                    .p_6()
                    .bg(cx.theme().background)
                    .border_1()
                    .border_color(cx.theme().border)
                    .rounded_lg()
                    .shadow_lg()
                    .max_w(px(400.))
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(if is_connecting {
                                Spinner::new().into_any_element()
                            } else {
                                Icon::new(IconName::CircleX)
                                    .with_size(px(24.))
                                    .text_color(cx.theme().danger)
                                    .into_any_element()
                            })
                            .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(
                                if is_connecting {
                                    t!("Connection.connecting").to_string()
                                } else {
                                    t!("Connection.disconnected").to_string()
                                },
                            )),
                    )
                    .when_some(error_msg, |el, msg| {
                        el.child(
                            div()
                                .text_sm()
                                .text_color(cx.theme().danger)
                                .max_w(px(350.))
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(msg),
                        )
                    })
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(if is_connecting {
                                t!("Connection.establishing").to_string()
                            } else {
                                t!("Connection.session_disconnected").to_string()
                            }),
                    )
                    .when(
                        !is_connecting && self.unknown_host_fingerprint.is_none(),
                        |el| {
                            el.child(
                                Button::new("reconnect-btn")
                                    .label(t!("Common.reconnect").to_string())
                                    .primary()
                                    .on_click(cx.listener(|this, _, _window, cx| {
                                        this.reconnect(cx);
                                    })),
                            )
                        },
                    )
                    // B3：未知主机待确认时只给"信任新主机并连接"，普通 reconnect 必然再次失败
                    .when(
                        !is_connecting && self.unknown_host_fingerprint.is_some(),
                        |el| {
                            el.child(
                                Button::new("trust-new-host-btn")
                                    .label(t!("Connection.trust_new_host").to_string())
                                    .primary()
                                    .on_click(cx.listener(|this, _, _window, cx| {
                                        this.trust_new_host_and_reconnect(cx);
                                    })),
                            )
                        },
                    ),
            )
    }

    fn render_extract_queue_row(
        &self,
        extract: ActiveExtract,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        h_flex()
            .gap_2()
            .items_center()
            .child(Icon::new(IconName::Unarchive).small())
            .child(
                div()
                    .id("extract-name")
                    .text_sm()
                    .min_w(px(120.))
                    .max_w(px(250.))
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(extract.name.clone()),
            )
            .child(div().flex_1().min_w(px(100.)).child(Spinner::new().small()))
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(t!("Extract.running").to_string()),
            )
    }

    fn render_transfer_queue(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let active_tasks = self.transfer_queue.active_tasks();
        let has_extract = self.active_extract.is_some();

        if active_tasks.is_empty() && !has_extract {
            return div().into_any_element();
        }

        v_flex()
            .border_t_1()
            .border_color(cx.theme().border)
            .p_2()
            .gap_1()
            .when_some(self.active_extract.clone(), |el, extract| {
                el.child(self.render_extract_queue_row(extract, cx))
            })
            .children(active_tasks.into_iter().map(|task| {
                let is_delete_op = matches!(
                    &task.operation,
                    TransferOperation::DeleteRemote { .. } | TransferOperation::DeleteLocal { .. }
                );

                let (icon, label) = match &task.operation {
                    TransferOperation::Upload { local_path, .. } => (
                        IconName::ArrowUp,
                        local_path
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_default(),
                    ),
                    TransferOperation::Download { remote_path, .. } => {
                        let name = remote_path.rsplit('/').next().unwrap_or(remote_path);
                        (IconName::ArrowDown, name.to_string())
                    }
                    TransferOperation::DeleteRemote { entries, .. } => (
                        IconName::Remove,
                        t!("Delete.delete_n_items", count = entries.len()).to_string(),
                    ),
                    TransferOperation::DeleteLocal { entries, .. } => (
                        IconName::Remove,
                        t!("Delete.delete_n_items", count = entries.len()).to_string(),
                    ),
                };

                let transferred = task.shared_progress.transferred.load(Ordering::Relaxed);
                let total = task.shared_progress.total.load(Ordering::Relaxed);
                let speed_bits = task.shared_progress.speed.load(Ordering::Relaxed);
                let speed = f64::from_bits(speed_bits);
                let is_scanning = task.shared_progress.scanning.load(Ordering::Relaxed);

                let current_file = task
                    .shared_progress
                    .current_file
                    .read()
                    .ok()
                    .and_then(|g| g.clone());
                let current_file_transferred = task
                    .shared_progress
                    .current_file_transferred
                    .load(Ordering::Relaxed);
                let current_file_total = task
                    .shared_progress
                    .current_file_total
                    .load(Ordering::Relaxed);

                let progress_pct = if total > 0 {
                    (transferred as f64 / total as f64 * 100.0) as u32
                } else {
                    0
                };

                let current_file_pct = if current_file_total > 0 {
                    (current_file_transferred as f64 / current_file_total as f64 * 100.0) as u32
                } else {
                    0
                };

                let task_id = task.id;
                let is_running = task.state == TransferTaskState::Running;
                let has_current_file = current_file.is_some();

                // 对于删除操作，显示当前正在删除的文件名
                let display_name = if is_delete_op {
                    if is_scanning {
                        t!("Delete.scanning").to_string()
                    } else if let Some(ref file) = current_file {
                        t!("Delete.deleting", name = file).to_string()
                    } else {
                        label.clone()
                    }
                } else if let Some(ref file) = current_file {
                    format!("{} - {}", label, file)
                } else {
                    label.clone()
                };
                let tooltip_name = display_name.clone();

                // 对于删除操作，始终使用总体进度
                let display_progress = if is_scanning {
                    0
                } else if is_delete_op {
                    progress_pct
                } else if has_current_file {
                    current_file_pct
                } else {
                    progress_pct
                };

                h_flex()
                    .gap_2()
                    .items_center()
                    .child(Icon::new(icon).small())
                    .child(
                        div()
                            .id(SharedString::from(format!("transfer-name-{}", task_id)))
                            .text_sm()
                            .min_w(px(120.))
                            .max_w(px(250.))
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(display_name)
                            .tooltip(move |window, cx| {
                                Tooltip::new(tooltip_name.clone()).build(window, cx)
                            }),
                    )
                    .child(div().flex_1().min_w(px(100.)).child(
                        Progress::new("file-transfer-process").value(display_progress as f32),
                    ))
                    .child(
                        div()
                            .text_xs()
                            .w(px(50.))
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_color(cx.theme().muted_foreground)
                            .child(match task.state {
                                TransferTaskState::Pending => "Pending".to_string(),
                                TransferTaskState::Running => {
                                    if is_scanning {
                                        t!("Common.scanning").to_string()
                                    } else if is_delete_op {
                                        format!("{}/{}", transferred, total)
                                    } else {
                                        format!("{}%", display_progress)
                                    }
                                }
                                TransferTaskState::Completed => "Done".to_string(),
                                TransferTaskState::Failed => "Failed".to_string(),
                                TransferTaskState::Cancelled => "Cancelled".to_string(),
                            }),
                    )
                    .when(has_current_file && !is_delete_op, |el| {
                        el.child(
                            div()
                                .text_xs()
                                .w(px(50.))
                                .text_color(cx.theme().muted_foreground)
                                .child(format!("{}%", progress_pct)),
                        )
                    })
                    .child(
                        div()
                            .text_xs()
                            .w(px(80.))
                            .text_color(cx.theme().muted_foreground)
                            .child(if is_running && speed > 0.0 && !is_delete_op {
                                format_speed(speed)
                            } else {
                                String::new()
                            }),
                    )
                    .child(
                        Button::new(SharedString::from(format!("cancel-{}", task_id)))
                            .icon(IconName::Close)
                            .ghost()
                            .xsmall()
                            .on_click(cx.listener(move |this, _, _window, cx| {
                                this.cancel_transfer(task_id, cx);
                            })),
                    )
            }))
            .into_any_element()
    }

    fn render_local_breadcrumb(&self, cx: &mut Context<Self>) -> Breadcrumb {
        let mut breadcrumb = Breadcrumb::new();
        let components: Vec<_> = self.local_current_path.components().collect();
        let total = components.len();
        const MAX_VISIBLE: usize = 4;

        if total <= MAX_VISIBLE {
            for (idx, component) in components.iter().enumerate() {
                let path_so_far: PathBuf = components[..=idx].iter().collect();
                let label = component.as_os_str().to_string_lossy().to_string();
                let label = if label.is_empty() || label == "/" {
                    "/".to_string()
                } else {
                    label
                };

                breadcrumb = breadcrumb.child(breadcrumb_item(label).on_click(cx.listener(
                    move |this, _, _window, cx| {
                        this.navigate_local_to(path_so_far.clone(), cx);
                    },
                )));
            }
        } else {
            let first_component = &components[0];
            let first_path: PathBuf = [first_component].iter().collect();
            let first_label = first_component.as_os_str().to_string_lossy().to_string();
            let first_label = if first_label.is_empty() || first_label == "/" {
                "/".to_string()
            } else {
                first_label
            };
            breadcrumb = breadcrumb.child(breadcrumb_item(first_label).on_click(cx.listener(
                move |this, _, _window, cx| {
                    this.navigate_local_to(first_path.clone(), cx);
                },
            )));

            breadcrumb = breadcrumb.child(breadcrumb_item("...").disabled(true));

            let visible_start = total - (MAX_VISIBLE - 2);
            for idx in visible_start..total {
                let path_so_far: PathBuf = components[..=idx].iter().collect();
                let label = components[idx].as_os_str().to_string_lossy().to_string();

                breadcrumb = breadcrumb.child(breadcrumb_item(label).on_click(cx.listener(
                    move |this, _, _window, cx| {
                        this.navigate_local_to(path_so_far.clone(), cx);
                    },
                )));
            }
        }

        breadcrumb
    }

    fn render_remote_breadcrumb(&self, cx: &mut Context<Self>) -> Breadcrumb {
        let mut breadcrumb = Breadcrumb::new();
        const MAX_VISIBLE: usize = 4;

        if self.remote_current_path == "." {
            breadcrumb = breadcrumb.child(breadcrumb_item("."));
        } else {
            let parts: Vec<&str> = self
                .remote_current_path
                .split('/')
                .filter(|s| !s.is_empty())
                .collect();

            let starts_with_slash = self.remote_current_path.starts_with('/');
            let total = parts.len() + if starts_with_slash { 1 } else { 0 };

            if total <= MAX_VISIBLE {
                if starts_with_slash {
                    breadcrumb = breadcrumb.child(breadcrumb_item("/").on_click(cx.listener(
                        |this, _, _window, cx| {
                            this.navigate_remote_to("/".to_string(), cx);
                        },
                    )));
                }

                for (idx, part) in parts.iter().enumerate() {
                    let path_so_far = if starts_with_slash {
                        format!("/{}", parts[..=idx].join("/"))
                    } else {
                        parts[..=idx].join("/")
                    };

                    breadcrumb = breadcrumb.child(breadcrumb_item(part.to_string()).on_click(
                        cx.listener(move |this, _, _window, cx| {
                            this.navigate_remote_to(path_so_far.clone(), cx);
                        }),
                    ));
                }
            } else {
                if starts_with_slash {
                    breadcrumb = breadcrumb.child(breadcrumb_item("/").on_click(cx.listener(
                        |this, _, _window, cx| {
                            this.navigate_remote_to("/".to_string(), cx);
                        },
                    )));
                }

                breadcrumb = breadcrumb.child(breadcrumb_item("...").disabled(true));

                let visible_count = MAX_VISIBLE - 2;
                let visible_start = parts.len().saturating_sub(visible_count);
                for idx in visible_start..parts.len() {
                    let path_so_far = if starts_with_slash {
                        format!("/{}", parts[..=idx].join("/"))
                    } else {
                        parts[..=idx].join("/")
                    };

                    breadcrumb =
                        breadcrumb.child(breadcrumb_item(parts[idx].to_string()).on_click(
                            cx.listener(move |this, _, _window, cx| {
                                this.navigate_remote_to(path_so_far.clone(), cx);
                            }),
                        ));
                }
            }
        }

        breadcrumb
    }

    fn render_local_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let breadcrumb = self.render_local_breadcrumb(cx);
        let selected_count = self.get_local_selected_count(cx);
        let has_selection = selected_count > 0;
        let local_path_input = self.local_path_input.clone();
        let is_editing = self.local_path_editing;
        let is_dragging = self.is_dragging_over_local;
        let can_go_back = self.can_go_back_local();
        let can_go_forward = self.can_go_forward_local();
        v_flex()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .border_r_1()
            .border_color(cx.theme().border)
            .child(
                h_flex()
                    .h_10()
                    .px_2()
                    .gap_2()
                    .items_center()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                Button::new("back")
                                    .icon(IconName::ChevronLeft)
                                    .ghost()
                                    .small()
                                    .disabled(!can_go_back)
                                    .on_click(cx.listener(|this, _, _window, cx| {
                                        this.go_back_local(cx);
                                    })),
                            )
                            .child(
                                Button::new("forward")
                                    .icon(IconName::ChevronRight)
                                    .ghost()
                                    .small()
                                    .disabled(!can_go_forward)
                                    .on_click(cx.listener(|this, _, _window, cx| {
                                        this.go_forward_local(cx);
                                    })),
                            ),
                    )
                    .child(if is_editing {
                        h_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .h_7()
                            .px_2()
                            .items_center()
                            .bg(cx.theme().secondary)
                            .rounded_md()
                            // 输入框未启用 clean_on_escape 时会把 Escape 冒泡到这里，用于退出编辑态
                            .on_action(cx.listener(|this, _: &Escape, _window, cx| {
                                this.cancel_local_path_editing(cx);
                            }))
                            // 面板内多数区域没有 track_focus，点击不会转移焦点也不会触发 Blur，
                            // 因此显式监听点击外部以退出编辑态
                            .on_mouse_down_out(cx.listener(|this, _, _window, cx| {
                                this.cancel_local_path_editing(cx);
                            }))
                            .child(
                                Input::new(&local_path_input)
                                    .small()
                                    .appearance(false)
                                    .cleanable(false)
                                    .w_full(),
                            )
                            .into_any_element()
                    } else {
                        h_flex()
                            .id("local-path-bar")
                            .flex_1()
                            .min_w(px(0.))
                            .h_7()
                            .px_2()
                            .items_center()
                            .bg(cx.theme().secondary)
                            .rounded_md()
                            .cursor_text()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.start_local_path_editing(window, cx);
                            }))
                            .child(breadcrumb.flex_1().min_w(px(0.)).overflow_hidden())
                            .into_any_element()
                    })
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                Button::new("refresh_local")
                                    .icon(IconName::Refresh)
                                    .ghost()
                                    .small()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.refresh_local_dir_with_window(window, cx);
                                    })),
                            )
                            .child(
                                Button::new("local_upload")
                                    .icon(IconName::Upload)
                                    .ghost()
                                    .small()
                                    .disabled(!has_selection)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.upload_selected(window, cx);
                                    })),
                            )
                            .child(
                                Button::new("local_new_folder")
                                    .icon(IconName::NewFolder)
                                    .ghost()
                                    .small()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.show_new_folder_dialog(PanelSide::Local, window, cx);
                                    })),
                            )
                            .child(
                                Button::new("local_delete")
                                    .icon(IconName::Remove)
                                    .ghost()
                                    .small()
                                    .disabled(!has_selection)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.delete_local_selected(window, cx);
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .id("local-drop-zone")
                    .flex_1()
                    .relative()
                    .drag_over::<ExternalPaths>(|el, _, _, cx| el.bg(cx.theme().drop_target))
                    .drag_over::<DraggedFileItems>(|el, _, _, cx| el.bg(cx.theme().drop_target))
                    .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                        this.is_dragging_over_local = false;
                        this.handle_local_drop(paths.paths().to_vec(), window, cx);
                    }))
                    .on_drop(cx.listener(|this, items: &DraggedFileItems, window, cx| {
                        tracing::info!("local-drop-zone on_drop: items count={}", items.len());
                        this.is_dragging_over_local = false;
                        if items.is_remote {
                            this.handle_remote_files_drop_to_local(items.clone(), window, cx);
                        }
                    }))
                    .child(self.local_panel.clone())
                    .when(is_dragging, |el| el.child(self.render_drop_overlay(cx))),
            )
    }

    fn render_remote_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let breadcrumb = self.render_remote_breadcrumb(cx);
        let selected_count = self.get_remote_selected_count(cx);
        let has_selection = selected_count > 0;
        let is_connected = self.connection_state == ConnectionState::Connected;
        let remote_path_input = self.remote_path_input.clone();
        let is_editing = self.remote_path_editing;
        let is_dragging = self.is_dragging_over_remote;
        let can_go_back = self.can_go_back_remote();
        let can_go_forward = self.can_go_forward_remote();
        v_flex()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .child(
                h_flex()
                    .h_10()
                    .px_2()
                    .gap_2()
                    .items_center()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                Button::new("remote_back")
                                    .icon(IconName::ChevronLeft)
                                    .ghost()
                                    .small()
                                    .disabled(!can_go_back)
                                    .on_click(cx.listener(|this, _, _window, cx| {
                                        this.go_back_remote(cx);
                                    })),
                            )
                            .child(
                                Button::new("remote_forward")
                                    .icon(IconName::ChevronRight)
                                    .ghost()
                                    .small()
                                    .disabled(!can_go_forward)
                                    .on_click(cx.listener(|this, _, _window, cx| {
                                        this.go_forward_remote(cx);
                                    })),
                            ),
                    )
                    .child(if is_editing {
                        h_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .h_7()
                            .px_2()
                            .items_center()
                            .bg(cx.theme().secondary)
                            .rounded_md()
                            // 输入框未启用 clean_on_escape 时会把 Escape 冒泡到这里，用于退出编辑态
                            .on_action(cx.listener(|this, _: &Escape, _window, cx| {
                                this.cancel_remote_path_editing(cx);
                            }))
                            // 面板内多数区域没有 track_focus，点击不会转移焦点也不会触发 Blur，
                            // 因此显式监听点击外部以退出编辑态
                            .on_mouse_down_out(cx.listener(|this, _, _window, cx| {
                                this.cancel_remote_path_editing(cx);
                            }))
                            .child(
                                Input::new(&remote_path_input)
                                    .small()
                                    .appearance(false)
                                    .cleanable(false)
                                    .w_full(),
                            )
                            .into_any_element()
                    } else {
                        h_flex()
                            .id("remote-path-bar")
                            .flex_1()
                            .min_w(px(0.))
                            .h_7()
                            .px_2()
                            .items_center()
                            .bg(cx.theme().secondary)
                            .rounded_md()
                            .cursor_text()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.start_remote_path_editing(window, cx);
                            }))
                            .child(breadcrumb.flex_1().min_w(px(0.)).overflow_hidden())
                            .into_any_element()
                    })
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                Button::new("refresh_remote")
                                    .icon(IconName::Refresh)
                                    .ghost()
                                    .small()
                                    .disabled(!is_connected)
                                    .tooltip(t!("Common.refresh"))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.refresh_remote_dir_with_window(window, cx);
                                    })),
                            )
                            .child(
                                Button::new("remote_download")
                                    .icon(IconName::ArrowDown)
                                    .ghost()
                                    .small()
                                    .tooltip(t!("Common.download"))
                                    .disabled(!has_selection || !is_connected)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.download_selected(window, cx);
                                    })),
                            )
                            .child(
                                Button::new("remote_new_folder")
                                    .icon(IconName::NewFolder)
                                    .ghost()
                                    .small()
                                    .tooltip(t!("File.new_folder"))
                                    .disabled(!is_connected)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.show_new_folder_dialog(PanelSide::Remote, window, cx);
                                    })),
                            )
                            .child(
                                Button::new("remote_delete")
                                    .icon(IconName::Remove)
                                    .tooltip(t!("Common.delete"))
                                    .ghost()
                                    .small()
                                    .disabled(!has_selection || !is_connected)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.delete_remote_selected(window, cx);
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .id("remote-drop-zone")
                    .flex_1()
                    .relative()
                    .when(is_connected, |el| {
                        el.drag_over::<ExternalPaths>(|el, _, _, cx| el.bg(cx.theme().drop_target))
                            .drag_over::<DraggedFileItems>(|el, _, _, cx| {
                                el.bg(cx.theme().drop_target)
                            })
                            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                                this.is_dragging_over_remote = false;
                                this.handle_remote_drop(paths.paths().to_vec(), window, cx);
                            }))
                            .on_drop(cx.listener(|this, items: &DraggedFileItems, window, cx| {
                                this.is_dragging_over_remote = false;
                                if !items.is_remote {
                                    this.handle_local_files_drop_to_remote(
                                        items.clone(),
                                        window,
                                        cx,
                                    );
                                }
                            }))
                    })
                    .child(match &self.connection_state {
                        ConnectionState::Connected => div()
                            .size_full()
                            .relative()
                            .child(self.remote_panel.clone())
                            .when(self.remote_loading, |el| {
                                el.child(
                                    div()
                                        .absolute()
                                        .inset_0()
                                        .bg(cx.theme().overlay)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(Spinner::new().with_size(Size::Large)),
                                )
                            })
                            .into_any_element(),
                        ConnectionState::Connecting => h_flex()
                            .size_full()
                            .justify_center()
                            .items_center()
                            .child(Spinner::new().with_size(Size::Large))
                            .child(
                                div()
                                    .ml_2()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(t!("Connection.connecting").to_string()),
                            )
                            .into_any_element(),
                        ConnectionState::Disconnected { .. } => h_flex()
                            .size_full()
                            .justify_center()
                            .items_center()
                            .child(
                                Icon::new(IconName::CircleX)
                                    .with_size(px(18.))
                                    .text_color(cx.theme().danger),
                            )
                            .child(
                                div()
                                    .ml_2()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(t!("Connection.disconnected").to_string()),
                            )
                            .into_any_element(),
                    })
                    .when(is_dragging && is_connected, |el| {
                        el.child(self.render_drop_overlay(cx))
                    }),
            )
    }
}

#[cfg(test)]
mod listing_tests {
    use super::{initial_remote_path, resolved_remote_path};

    #[test]
    fn initial_remote_path_prefers_configured_directory() {
        assert_eq!(initial_remote_path(Some("/srv/www")), "/srv/www");
    }

    #[test]
    fn initial_remote_path_defaults_to_server_directory_when_empty() {
        assert_eq!(initial_remote_path(None), ".");
        assert_eq!(initial_remote_path(Some("   ")), ".");
    }

    #[test]
    fn resolved_remote_path_prefers_realpath_result() {
        assert_eq!(
            resolved_remote_path("logs", Some("/home/demo/logs".to_string())),
            "/home/demo/logs"
        );
        assert_eq!(resolved_remote_path("logs", None), "logs");
    }
}

impl EventEmitter<TabContentEvent> for SftpView {}
impl EventEmitter<SftpViewEvent> for SftpView {}

impl TabContent for SftpView {
    fn content_key(&self) -> &'static str {
        "SFTP"
    }

    fn title(&self, _cx: &App) -> SharedString {
        // 如果有序号，添加到标题后
        if let Some(index) = self.tab_index {
            format!("{}({})", self.connection_name, index).into()
        } else {
            self.connection_name.clone().into()
        }
    }

    fn icon(&self, _cx: &App) -> Option<Icon> {
        Some(Icon::new(IconName::Folder1).color().with_size(Size::Medium))
    }

    fn closeable(&self, _cx: &App) -> bool {
        true
    }

    fn dump(&self, cx: &App) -> JsonValue {
        let Some(connection_id) = self.stored_connection.id else {
            return JsonValue::Null;
        };

        ConnectionRestorePayload {
            kind: ConnectionRestoreKind::Sftp,
            connection_id: Some(connection_id),
            workspace_id: None,
            active_connection_id: None,
            local_terminal: None,
            ssh_terminal: None,
            title: self.title(cx).to_string(),
        }
        .into_tab_data()
    }

    fn try_close(
        &mut self,
        _tab_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Task<bool> {
        // 检查是否有正在进行的传输任务
        let active_tasks = self.transfer_queue.active_tasks();
        if !active_tasks.is_empty() || self.active_extract.is_some() {
            // 有正在进行的任务，弹出确认对话框
            let (tx, rx) = tokio::sync::oneshot::channel::<bool>();
            let tx = Arc::new(std::sync::Mutex::new(Some(tx)));

            let task_count = active_tasks.len();
            let tx_ok = tx.clone();
            let tx_cancel = tx;

            window.open_dialog(cx, move |dialog, _window, _cx| {
                let tx_ok = tx_ok.clone();
                let tx_cancel = tx_cancel.clone();
                dialog
                    .title(t!("Dialog.confirm_close").to_string())
                    .w(px(400.))
                    .child(
                        v_flex()
                            .gap_2()
                            .child(t!("Transfer.has_active_tasks", count = task_count).to_string())
                            .child(t!("Transfer.confirm_close_warning").to_string()),
                    )
                    .confirm()
                    .button_props(
                        DialogButtonProps::default()
                            .ok_text(t!("Common.close").to_string())
                            .cancel_text(t!("Common.cancel").to_string()),
                    )
                    .on_ok(move |_, window, cx| {
                        window.close_dialog(cx);
                        if let Ok(mut guard) = tx_ok.lock() {
                            if let Some(sender) = guard.take() {
                                let _ = sender.send(true);
                            }
                        }
                        true
                    })
                    .on_cancel(move |_, window, cx| {
                        window.close_dialog(cx);
                        if let Ok(mut guard) = tx_cancel.lock() {
                            if let Some(sender) = guard.take() {
                                let _ = sender.send(false);
                            }
                        }
                        true
                    })
                    .overlay_closable(false)
                    .close_button(true)
            });

            let client = self.sftp_client.take();
            // 预先创建断开连接的 tokio task（但还不执行）
            let disconnect_task = client.clone().map(|c| {
                Tokio::spawn(cx, async move {
                    let mut guard = c.lock().await;
                    if let Err(e) = guard.disconnect().await {
                        tracing::error!("关闭 SFTP 连接失败: {}", e);
                    }
                })
            });

            return cx.spawn(async move |this, cx| {
                let confirmed = rx.await.unwrap_or(false);
                if confirmed {
                    let _ = this.update(cx, |this, cx| {
                        this.cancel_all_transfers();
                        cx.notify();
                    });
                    // 用户确认关闭，断开连接
                    if let Some(task) = disconnect_task {
                        let _ = task.await;
                    }
                    let _ = this.update(cx, |this, cx| {
                        this.set_connection_active(false, cx);
                    });
                    true
                } else {
                    // 用户取消，恢复 client
                    let _ = this.update(cx, |this, _cx| {
                        this.sftp_client = client;
                    });
                    false
                }
            });
        }

        // 没有活跃任务，直接关闭
        if let Some(client) = self.sftp_client.take() {
            let task = Tokio::spawn(cx, async move {
                let mut guard = client.lock().await;
                if let Err(e) = guard.disconnect().await {
                    tracing::error!("关闭 SFTP 连接失败: {}", e);
                }
            });
            return cx.spawn(async move |this, cx| {
                let _ = task.await;
                let _ = this.update(cx, |this, cx| {
                    this.set_connection_active(false, cx);
                });
                true
            });
        }
        self.set_connection_active(false, cx);
        gpui::Task::ready(true)
    }

    fn force_close(
        &mut self,
        _tab_id: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Task<bool> {
        self.cancel_all_transfers();
        let client = self.sftp_client.take();
        self.set_connection_active(false, cx);

        if let Some(client) = client {
            let task = Tokio::spawn(cx, async move {
                let mut guard = client.lock().await;
                if let Err(e) = guard.disconnect().await {
                    tracing::error!("强制关闭 SFTP 连接失败: {}", e);
                }
            });
            return cx.spawn(async move |_this, _cx| {
                let _ = task.await;
                true
            });
        }

        gpui::Task::ready(true)
    }

    fn running_state(&self, cx: &App) -> Option<RunningState> {
        let active_count = self.transfer_queue.active_tasks().len();
        if active_count == 0 {
            return None;
        }

        RunningState::sftp(
            self.title(cx),
            t!("RunningState.sftp.activity", count = active_count).into(),
        )
    }
}

impl Focusable for SftpView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for SftpView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_disconnected = matches!(self.connection_state, ConnectionState::Disconnected { .. });
        v_flex()
            .size_full()
            .relative()
            .bg(cx.theme().background)
            .child(
                h_flex()
                    .flex_1()
                    .child(self.render_local_panel(cx))
                    .child(self.render_remote_panel(cx)),
            )
            .child(self.render_transfer_queue(cx))
            .when(is_disconnected, |el| {
                el.child(self.render_connection_overlay(cx))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{should_apply_local_listing, should_apply_remote_listing};
    use std::path::Path;

    #[test]
    fn only_apply_remote_listing_for_active_path() {
        assert!(should_apply_remote_listing("/srv/app", "/srv/app"));
        assert!(!should_apply_remote_listing("/srv/other", "/srv/app"));
    }

    #[test]
    fn only_apply_local_listing_for_active_path() {
        assert!(should_apply_local_listing(
            Path::new("/tmp/a"),
            Path::new("/tmp/a")
        ));
        assert!(!should_apply_local_listing(
            Path::new("/tmp/b"),
            Path::new("/tmp/a")
        ));
    }
}

#[cfg(test)]
mod extract_archive_tests {
    use super::{
        ExtractConflictAction, archive_kind_for_name, build_remote_extract_command,
        build_remote_extract_conflict_check_command,
    };

    #[test]
    fn archive_kind_for_name_detects_common_suffixes() {
        assert!(archive_kind_for_name("a.tar.gz").is_some());
        assert!(archive_kind_for_name("b.ZIP").is_some());
        assert!(archive_kind_for_name("c.txt").is_none());
    }

    #[test]
    fn build_remote_extract_command_for_zip() {
        let command = build_remote_extract_command(
            "/tmp/demo.zip",
            "demo.zip",
            ExtractConflictAction::Overwrite,
        )
        .expect("zip");
        assert!(command.contains("unzip -o"));
    }

    #[test]
    fn build_remote_extract_conflict_check_for_gzip() {
        let command = build_remote_extract_conflict_check_command("/tmp/app.log.gz", "app.log.gz")
            .expect("gz");
        assert!(command.contains("app.log"));
    }
}
