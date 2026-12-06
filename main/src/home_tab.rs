use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use db_view::connection_form_window::{ConnectionFormWindow, ConnectionFormWindowConfig};
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, AsyncApp, BorrowAppContext, Bounds, Context, DragMoveEvent,
    ElementId, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, InteractiveElement,
    IntoElement, KeyBinding, ParentElement, Pixels, Point, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Subscription, WeakEntity, Window, actions, div, px,
};
use gpui_component::menu::DropdownMenu;
use gpui_component::{
    ActiveTheme, Disableable, ElementExt, Icon, IconName, InteractiveElementExt, Sizable, Size,
    StyledExt, WindowExt, WindowsSurfaceLayer, app_style,
    button::{Button, ButtonCustomVariant, ButtonVariant, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputEvent, InputState},
    layered_level_surface_color,
    list::{List, ListState},
    menu::PopupMenuItem,
    popover::Popover,
    tokens::Radius,
    tooltip::Tooltip,
    v_flex,
};
use mongodb_view::{MongoFormWindow, MongoFormWindowConfig};
use one_core::cloud_sync::{
    BlobVault, CloudSyncService, ConflictResolution, GithubGistVault, GoogleDriveVault,
    OneDriveVault, SyncConflict, SyncEngine, UserInfo,
};
use one_core::connection_notifier::{ConnectionDataEvent, emit_connection_event, get_notifier};
use one_core::crypto;
use one_core::popup_window::{PopupWindowOptions, open_popup_window};
use one_core::storage::RemoteDesktopProtocol;
use one_core::storage::traits::Repository;
use one_core::storage::{
    ActiveConnections, ConnectionRepository, ConnectionType, DatabaseType, GlobalStorageState,
    PendingCloudDeletionMetadata, PendingCloudDeletionRepository, RedisMode, StoredConnection,
    Workspace, WorkspaceRepository,
};
use one_core::tab_container::{TabContainer, TabContent, TabContentEvent};
use port_forwarding::{
    DynamicForwardingRequest, LocalForwardingRequest, PortForwardingRuntime,
    build_dynamic_forwarding_request, build_local_forwarding_request,
};
use port_forwarding_view::{PortForwardingFormWindow, PortForwardingFormWindowConfig};
use redis_view::{RedisFormWindow, RedisFormWindowConfig};
use remote_desktop_view::remote_desktop_form::{
    RemoteDesktopFormWindow, RemoteDesktopFormWindowConfig,
};
use rust_i18n::t;
use terminal_view::{SshFormWindow, SshFormWindowConfig};

use crate::auth::AuthService;
use crate::connection_restore::{
    ResolvedConnectionRestoreItem, open_connection_restore_dialog, resolve_restore_items,
};
use crate::home::home_connection_quick_open::ConnectionQuickOpenDelegate;
use crate::home::home_strategy::build_connection_open_strategy;
use crate::home::home_workspace_filter::{WorkspaceFilterDelegate, show_workspace_dialog};
use crate::new_connection::NewConnectionWindow;
use crate::setting_tab::{
    AppSettings, ConnectionListSortField, ConnectionListSortOrder, ConnectionListViewMode,
    GlobalCurrentUser,
};
use one_core::connection_restore::{ConnectionRestoreKind, ConnectionRestoreSnapshot};

actions!(home_tab, [OpenConnectionQuickOpen, NewConnectionShortcut]);

/// 应用启动恢复开关：关闭时清理磁盘上的待恢复快照。
///
/// 快照本身由启动路径从已解析的 `tab_state.json` 生成并传入，
/// 这里不再读盘。
fn apply_restore_snapshot_gate(
    settings: &AppSettings,
    snapshot: Option<ConnectionRestoreSnapshot>,
) -> Option<ConnectionRestoreSnapshot> {
    if !settings.restore_connections_on_startup {
        crate::connection_restore::clear_pending_connection_restore_snapshot();
        return None;
    }

    snapshot
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SyncFeedbackLevel {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SyncFeedback {
    level: SyncFeedbackLevel,
    message: String,
}

struct SyncResultNotification;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ManualInsertPosition {
    Before,
    After,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ManualDropIndicatorEdge {
    Top,
    Bottom,
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WorkspaceDropPreview {
    target_workspace_id: i64,
    position: ManualInsertPosition,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ConnectionDropPreview {
    workspace_id: Option<i64>,
    target_connection_id: i64,
    position: ManualInsertPosition,
    edge: ManualDropIndicatorEdge,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct DragPreviewSize {
    width: f32,
    height: f32,
}

#[derive(Clone)]
struct DragWorkspace {
    workspace_id: i64,
    name: SharedString,
    preview_size: Option<DragPreviewSize>,
}

impl Render for DragWorkspace {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let preview_size = self.preview_size.unwrap_or(DragPreviewSize {
            width: 280.0,
            height: 40.0,
        });
        div()
            .id("drag-workspace")
            .cursor_grabbing()
            .flex()
            .items_center()
            .w(px(preview_size.width))
            .h(px(preview_size.height))
            .px_3()
            .py_2()
            .rounded_lg()
            .border_1()
            .border_color(cx.theme().drag_border)
            .bg(cx.theme().drop_target.opacity(0.95))
            .text_color(cx.theme().foreground)
            .shadow_lg()
            .child(self.name.clone())
    }
}

#[derive(Clone)]
struct DragConnection {
    connection_id: i64,
    workspace_id: Option<i64>,
    name: SharedString,
    preview_size: Option<DragPreviewSize>,
}

impl Render for DragConnection {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let preview_size = self.preview_size.unwrap_or(DragPreviewSize {
            width: 320.0,
            height: 58.0,
        });
        div()
            .id("drag-connection")
            .cursor_grabbing()
            .flex()
            .items_center()
            .w(px(preview_size.width))
            .h(px(preview_size.height))
            .px_3()
            .py_2()
            .rounded_lg()
            .border_1()
            .border_color(cx.theme().drag_border)
            .bg(cx.theme().drop_target.opacity(0.95))
            .text_color(cx.theme().foreground)
            .shadow_lg()
            .child(self.name.clone())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ConnectionWorkspaceMovePlan {
    source_workspace_id: Option<i64>,
    target_workspace_id: Option<i64>,
    source_connection_ids: Vec<i64>,
    target_connection_ids: Vec<i64>,
}

/// 首页连接列表的派生渲染数据。
///
/// 首页每次重绘都会遍历全部连接：若每帧都反序列化 `params` JSON、深拷贝连接对象
/// 并 `format!` 生成元素 ID，连接数量一多就会成为帧率瓶颈。
/// 这里把解析结果与预生成的 ID 缓存在 [`HomePage::connection_render_cache`] 中，
/// 只在连接名称、类型或参数发生变化时重建。
#[derive(Clone)]
struct ConnectionRenderEntry {
    /// `connection_type` + `name` + `params` 的指纹，用于判断缓存是否过期
    fingerprint: u64,
    /// 连接名称
    name: SharedString,
    /// 卡片副标题（`DatabaseType::External` 的文案随语言变化，渲染时再生成）
    subtitle: Option<SharedString>,
    /// 数据库类型（仅数据库连接有效），用于渲染图标
    database_type: Option<DatabaseType>,
    /// 搜索匹配用的小写字段
    search_fields: Vec<String>,
    /// 预生成的元素 ID
    element_ids: ConnectionElementIds,
}

/// 预生成的连接元素 ID，避免每帧 `format!` 分配字符串。
#[derive(Clone)]
struct ConnectionElementIds {
    card: SharedString,
    name: SharedString,
    info: SharedString,
    group: SharedString,
    sftp: SharedString,
    edit: SharedString,
    duplicate: SharedString,
    remove: SharedString,
    list_item: SharedString,
    list_sftp: SharedString,
    list_edit: SharedString,
    list_duplicate: SharedString,
    list_remove: SharedString,
}

/// 快速 64 位哈希（分块处理，接近 FxHash 的吞吐）。
///
/// 仅用于判断连接参数是否发生变化，不参与任何安全用途。
fn fast_hash_bytes(seed: u64, bytes: &[u8]) -> u64 {
    const MULTIPLIER: u64 = 0x51_7c_c1_b7_27_22_0a_95;
    let mut hash = seed;
    let mut chunks = bytes.chunks_exact(8);
    for chunk in chunks.by_ref() {
        // chunks_exact(8) 保证每块长度恒为 8，直接拷贝避免 unwrap
        let mut buf = [0u8; 8];
        buf.copy_from_slice(chunk);
        let value = u64::from_le_bytes(buf);
        hash = (hash.rotate_left(5) ^ value).wrapping_mul(MULTIPLIER);
    }
    for &byte in chunks.remainder() {
        hash = (hash ^ byte as u64).wrapping_mul(MULTIPLIER);
    }
    hash
}

/// 计算连接派生数据的指纹。
///
/// 名称、类型或参数（`params` JSON）任一变化时指纹随之变化，
/// 据此在重绘时判断缓存是否需要重建。
///
/// 各字段长度混入哈希，避免 `name` 与 `params` 的边界产生歧义
/// （例如 name="ab" + params="cd" 与 name="abcd" + params="" 会得到同一串字节）。
fn connection_render_fingerprint(conn: &StoredConnection) -> u64 {
    const MULTIPLIER: u64 = 0x51_7c_c1_b7_27_22_0a_95;
    let mut hash: u64 = 0x9e37_79b9_7f4a_7c15;
    hash = hash
        .wrapping_mul(MULTIPLIER)
        .wrapping_add(conn.name.len() as u64);
    hash = fast_hash_bytes(hash, conn.name.as_bytes());
    hash = hash
        .wrapping_mul(MULTIPLIER)
        .wrapping_add(conn.params.len() as u64);
    hash = fast_hash_bytes(hash, conn.params.as_bytes());
    hash.wrapping_mul(MULTIPLIER)
        .wrapping_add(conn.connection_type as u64)
}

/// 解析连接参数并生成首页渲染所需的派生数据。
///
/// 这里只做一次 `params` 反序列化，副标题、图标类型与搜索字段都从同一份解析结果推导，
/// 避免首页每帧对同一个连接重复解析。
fn build_connection_render_entry(conn: &StoredConnection) -> ConnectionRenderEntry {
    let mut subtitle: Option<SharedString> = None;
    let mut database_type: Option<DatabaseType> = None;
    // 搜索字段统一转成小写，匹配时直接做子串比较
    let mut search_fields: Vec<String> = vec![conn.name.to_lowercase()];

    match conn.connection_type {
        ConnectionType::Database => {
            if let Ok(params) = conn.to_db_connection() {
                database_type = Some(params.database_type);
                // 外部驱动已移除：存量 External 连接显示停止支持提示（文案随语言变化，渲染时生成）
                if !matches!(params.database_type, DatabaseType::External) {
                    subtitle = Some(
                        if matches!(params.database_type, DatabaseType::SQLite) {
                            params.host.clone()
                        } else {
                            let database = match params.database.as_ref() {
                                Some(database) => format!("/{}", database),
                                None => String::new(),
                            };
                            format!(
                                "{}@{}:{}{}",
                                params.username, params.host, params.port, database
                            )
                        }
                        .into(),
                    );
                }
                search_fields.push(params.host.to_lowercase());
                search_fields.push(params.port.to_string());
                search_fields.push(params.username.to_lowercase());
                if let Some(database) = params.database.as_ref() {
                    search_fields.push(database.to_lowercase());
                }
                search_fields.push(
                    format!("{}@{}:{}", params.username, params.host, params.port).to_lowercase(),
                );
            }
        }
        ConnectionType::SshSftp => {
            if let Ok(params) = conn.to_ssh_params() {
                subtitle =
                    Some(format!("{}@{}:{}", params.username, params.host, params.port).into());
                search_fields.push(params.host.to_lowercase());
                search_fields.push(params.port.to_string());
                search_fields.push(params.username.to_lowercase());
                search_fields.push(
                    format!("{}@{}:{}", params.username, params.host, params.port).to_lowercase(),
                );
            }
        }
        ConnectionType::Redis => {
            if let Ok(params) = conn.to_redis_params() {
                subtitle = Some(
                    match params.mode {
                        RedisMode::Standalone => {
                            format!("{}:{}/{}", params.host, params.port, params.db_index)
                        }
                        RedisMode::Sentinel => {
                            let (master_name, sentinel_count) = params
                                .sentinel
                                .as_ref()
                                .map(|sentinel| {
                                    (sentinel.master_name.as_str(), sentinel.sentinels.len())
                                })
                                .unwrap_or(("sentinel", 0));
                            format!("{} (sentinel:{})", master_name, sentinel_count)
                        }
                        RedisMode::Cluster => {
                            let node_count = params
                                .cluster
                                .as_ref()
                                .map(|cluster| cluster.nodes.len())
                                .unwrap_or(0);
                            format!("cluster ({} nodes)", node_count)
                        }
                    }
                    .into(),
                );
                search_fields.push(params.host.to_lowercase());
                search_fields.push(params.port.to_string());
                if let Some(username) = params.username.as_ref() {
                    search_fields.push(username.to_lowercase());
                }
            }
        }
        ConnectionType::MongoDB => {
            if let Ok(params) = conn.to_mongodb_params() {
                subtitle = Some(
                    if !params.host.is_empty() {
                        if let Some(port) = params.port {
                            format!("{}:{}", params.host, port)
                        } else {
                            params.host.clone()
                        }
                    } else if !params.connection_string.is_empty() {
                        params.connection_string.clone()
                    } else {
                        "MongoDB".to_string()
                    }
                    .into(),
                );
                search_fields.push(params.host.to_lowercase());
                if let Some(port) = params.port {
                    search_fields.push(port.to_string());
                }
                if let Some(username) = params.username.as_ref() {
                    search_fields.push(username.to_lowercase());
                }
                if let Some(database) = params.database.as_ref() {
                    search_fields.push(database.to_lowercase());
                }
                search_fields.push(params.connection_string.to_lowercase());
            }
        }
        ConnectionType::PortForwarding => {
            if let Ok(params) = conn.to_port_forwarding_params() {
                subtitle = Some(
                    match params.kind {
                        one_core::storage::PortForwardingKind::Local => format!(
                            "{}:{} -> {}:{}",
                            params.bind_host,
                            params.bind_port,
                            params.target_host,
                            params.target_port
                        ),
                        one_core::storage::PortForwardingKind::Dynamic => {
                            format!("SOCKS {}:{}", params.bind_host, params.bind_port)
                        }
                    }
                    .into(),
                );
            }
        }
        ConnectionType::Rdp | ConnectionType::Vnc => {
            if let Ok(params) = conn.to_remote_desktop_params() {
                subtitle = Some(format!("{}:{}", params.host, params.port).into());
            }
        }
        _ => {}
    }

    let id = conn.id.unwrap_or(0);
    ConnectionRenderEntry {
        fingerprint: connection_render_fingerprint(conn),
        name: SharedString::from(conn.name.clone()),
        subtitle,
        database_type,
        search_fields,
        element_ids: ConnectionElementIds {
            card: SharedString::from(format!("conn-card-{}", id)),
            name: SharedString::from(format!("conn-name-{}", id)),
            info: SharedString::from(format!("conn-info-{}", id)),
            group: SharedString::from(format!("conn-card-group-{}", id)),
            sftp: SharedString::from(format!("sftp-conn-{}", id)),
            edit: SharedString::from(format!("edit-conn-{}", id)),
            duplicate: SharedString::from(format!("duplicate-conn-{}", id)),
            remove: SharedString::from(format!("delete-conn-{}", id)),
            list_item: SharedString::from(format!("conn-list-item-{}", id)),
            list_sftp: SharedString::from(format!("list-sftp-conn-{}", id)),
            list_edit: SharedString::from(format!("list-edit-conn-{}", id)),
            list_duplicate: SharedString::from(format!("list-duplicate-conn-{}", id)),
            list_remove: SharedString::from(format!("list-delete-conn-{}", id)),
        },
    }
}

/// 连接卡片副标题。
///
/// 解析结果来自派生数据缓存，不再每帧反序列化 `params` JSON。
fn connection_subtitle(entry: &ConnectionRenderEntry) -> Option<SharedString> {
    // 外部驱动已移除：存量 External 连接显示停止支持提示（文案随语言变化，渲染时生成）
    if entry.database_type == Some(DatabaseType::External) {
        return Some(SharedString::from(
            t!("Home.external_driver_subtitle").to_string(),
        ));
    }
    entry.subtitle.clone()
}

/// 渲染连接图标。
fn render_connection_icon(
    connection_type: ConnectionType,
    database_type: Option<DatabaseType>,
    size: f32,
) -> AnyElement {
    let icon = match connection_type {
        ConnectionType::Database => database_type
            .map(|database_type| database_type.as_icon())
            .unwrap_or_else(|| IconName::Database.color())
            .with_size(px(size))
            .text_color(gpui::white()),
        ConnectionType::SshSftp => IconName::TerminalColor
            .color()
            .with_size(px(size))
            .text_color(gpui::rgb(0x8b5cf6)),
        ConnectionType::Redis => IconName::Redis
            .color()
            .with_size(px(size))
            .text_color(gpui::white()),
        ConnectionType::MongoDB => IconName::MongoDB
            .color()
            .with_size(px(size))
            .text_color(gpui::white()),
        ConnectionType::PortForwarding => IconName::PortForwardingColor
            .color()
            .with_size(px(size))
            .text_color(gpui::white()),
        ConnectionType::Rdp => IconName::Rdp
            .color()
            .with_size(px(size))
            .text_color(gpui::white()),
        ConnectionType::Vnc => IconName::Vnc
            .color()
            .with_size(px(size))
            .text_color(gpui::white()),
        _ => IconName::Server
            .color()
            .with_size(px(size))
            .text_color(gpui::white()),
    };

    icon.into_any_element()
}

pub fn init(cx: &mut App) {
    cx.bind_keys([
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-o", OpenConnectionQuickOpen, None),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("alt-o", OpenConnectionQuickOpen, None),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-n", NewConnectionShortcut, None),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("alt-n", NewConnectionShortcut, None),
    ]);
}

// HomePage Entity - 管理 home 页面的所有状态

pub struct HomePage {
    focus_handle: FocusHandle,
    selected_filter: ConnectionType,
    pub(crate) workspaces: Vec<Workspace>,
    pub(crate) connections: Vec<StoredConnection>,
    pub(crate) tab_container: Entity<TabContainer>,
    pub(crate) terminal_views: Vec<WeakEntity<terminal_view::TerminalView>>,
    search_input: Entity<InputState>,
    search_query: Entity<String>,
    pub(crate) editing_connection_id: Option<i64>,
    selected_connection_id: Option<i64>,
    pub(crate) filtered_workspace_ids: HashSet<i64>,
    collapsed_workspaces: HashSet<i64>,
    pub(crate) workspace_filter_open: bool,
    workspace_filter_list: Option<Entity<ListState<WorkspaceFilterDelegate>>>,
    pub(crate) _subscriptions: Vec<Subscription>,
    /// 云同步服务
    cloud_sync_service: Arc<std::sync::RwLock<CloudSyncService>>,
    /// 云端加载错误信息
    cloud_error: Option<String>,
    /// 最近一次同步反馈，用于主界面显式展示
    sync_feedback: Option<SyncFeedback>,
    /// 手动排序时工作区的当前插入预览位置
    workspace_drop_preview: Option<WorkspaceDropPreview>,
    /// 手动排序时连接项的当前插入预览位置
    connection_drop_preview: Option<ConnectionDropPreview>,
    /// 手动排序时跨工作区移动连接的目标工作区
    connection_workspace_drop_target: Option<i64>,
    /// 当前处于拖拽中的连接 ID，仅用于渲染层隐藏源卡片
    dragging_connection_id: Option<i64>,
    /// 工作区拖拽预览的实际尺寸缓存
    workspace_drag_preview_sizes: HashMap<i64, DragPreviewSize>,
    /// 连接列表项拖拽预览的实际尺寸缓存
    connection_list_drag_preview_sizes: HashMap<i64, DragPreviewSize>,
    /// 连接卡片拖拽预览的实际尺寸缓存
    connection_card_drag_preview_sizes: HashMap<i64, DragPreviewSize>,
    /// 连接卡片最近一次渲染的实际边界
    connection_card_bounds: HashMap<i64, Bounds<Pixels>>,
    /// 首页连接列表的派生渲染数据缓存（副标题、图标类型、搜索字段、元素 ID）
    connection_render_cache: HashMap<i64, ConnectionRenderEntry>,
    /// 刷新派生数据缓存时复用的存活连接 ID 缓冲区
    live_connection_ids: HashSet<i64>,
    /// 各工作区连接卡片网格最近一次渲染的实际边界
    connection_grid_bounds: HashMap<Option<i64>, Bounds<Pixels>>,
    /// 是否正在同步
    syncing: bool,
    /// 同步期间收到的新同步请求
    sync_requested: bool,
    /// 待处理的同步冲突
    pending_conflicts: Vec<SyncConflict>,
    /// 认证服务
    auth_service: Arc<AuthService>,
    /// 当前登录用户
    current_user: Option<UserInfo>,
    /// 是否正在登录
    logging_in: bool,
    /// 认证错误消息（登录/注册失败时设置）
    auth_error: Option<String>,
    /// 待处理的连接恢复快照
    pending_connection_restore_snapshot: Option<ConnectionRestoreSnapshot>,
    /// 恢复标签时保存的原始活动标签索引（用于跳过恢复后恢复该标签）
    saved_active_tab_index: Option<usize>,
    /// 工作区是否已完成初次加载
    workspaces_loaded: bool,
    /// 连接是否已完成初次加载
    connections_loaded: bool,
    /// 恢复提示是否已经弹出
    connection_restore_prompt_opened: bool,
    /// 连接恢复条目的 PTY 探测是否在后台进行中
    connection_restore_probe_pending: bool,
    /// 后台探测完成的条目；下一次 render 拿到 window 后据此打开对话框
    connection_restore_probed_items: Option<Vec<ResolvedConnectionRestoreItem>>,
    /// 首页内容滚动位置
    scroll_handle: ScrollHandle,
    /// 启动恢复主密钥失败后，在首帧延迟弹出解锁对话框。
    master_key_unlock_prompt_pending: bool,
    /// 防止主密钥对话框被启动提示和用户点击重复打开。
    master_key_dialog_open: bool,
    /// 启动期主密钥恢复仍在后台进行；此间不加载连接，避免误判为「已锁定」。
    master_key_restore_pending: bool,
    /// 端口转发运行时（本地/动态 SOCKS 隧道）
    port_forwarding_runtime: std::sync::Arc<tokio::sync::Mutex<PortForwardingRuntime>>,
}

impl HomePage {
    pub fn new(
        tab_container: Entity<TabContainer>,
        window: &mut Window,
        pending_restore_snapshot: Option<ConnectionRestoreSnapshot>,
        cx: &mut Context<Self>,
    ) -> Self {
        let settings = AppSettings::global(cx).clone();
        let search_query = cx.new(|_| String::new());
        let search_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("Home.search_placeholder"))
                .clean_on_escape()
        });

        // 订阅搜索输入变化
        let query_clone = search_query.clone();
        cx.subscribe_in(
            &search_input,
            window,
            move |_this, _input, event, _window, cx| {
                if let InputEvent::Change = event {
                    query_clone.update(cx, |q, cx| {
                        *q = _input.read(cx).text().to_string();
                        cx.notify();
                    });
                    cx.notify();
                }
            },
        )
        .detach();

        let mut page = Self {
            focus_handle: cx.focus_handle(),
            selected_filter: ConnectionType::All,
            workspaces: Vec::new(),
            connections: Vec::new(),
            tab_container,
            terminal_views: Vec::new(),
            search_input,
            search_query,
            editing_connection_id: None,
            selected_connection_id: None,
            filtered_workspace_ids: HashSet::new(),
            collapsed_workspaces: HashSet::new(),
            workspace_filter_open: false,
            workspace_filter_list: None,
            _subscriptions: Vec::new(),
            cloud_sync_service: Arc::new(std::sync::RwLock::new(CloudSyncService::new())),
            cloud_error: None,
            sync_feedback: None,
            workspace_drop_preview: None,
            connection_drop_preview: None,
            connection_workspace_drop_target: None,
            dragging_connection_id: None,
            workspace_drag_preview_sizes: HashMap::new(),
            connection_list_drag_preview_sizes: HashMap::new(),
            connection_card_drag_preview_sizes: HashMap::new(),
            connection_card_bounds: HashMap::new(),
            connection_render_cache: HashMap::new(),
            live_connection_ids: HashSet::new(),
            connection_grid_bounds: HashMap::new(),
            syncing: false,
            sync_requested: false,
            pending_conflicts: Vec::new(),
            auth_service: crate::auth::get_auth_service(cx),
            current_user: None,
            logging_in: false,
            auth_error: None,
            pending_connection_restore_snapshot: apply_restore_snapshot_gate(
                &settings,
                pending_restore_snapshot,
            ),
            saved_active_tab_index: None,
            workspaces_loaded: false,
            connections_loaded: false,
            connection_restore_prompt_opened: false,
            connection_restore_probe_pending: false,
            connection_restore_probed_items: None,
            scroll_handle: ScrollHandle::new(),
            master_key_unlock_prompt_pending: false,
            master_key_dialog_open: false,
            master_key_restore_pending: true,
            port_forwarding_runtime: std::sync::Arc::new(tokio::sync::Mutex::new(
                PortForwardingRuntime::new(),
            )),
        };

        // 异步加载工作区
        page.load_workspaces(cx);

        // 主密钥恢复包含 Keychain/DPAPI 读取与 Argon2id 派生（约百毫秒级），
        // 放到后台执行，避免阻塞首帧；连接列表在恢复完成后统一加载。
        cx.spawn(async move |this, cx: &mut AsyncApp| {
            let key_restored = smol::unblock(crypto::try_restore_master_key).await;
            _ = this.update(cx, |this, cx| {
                this.master_key_restore_pending = false;

                if key_restored {
                    tracing::info!("{}", t!("HomeSession.master_key_restored"));
                } else if crypto::has_repo_password_set() {
                    // 有验证文件但恢复失败，提示用户需要重新输入密钥
                    tracing::warn!("{}", t!("HomeSession.master_key_restore_failed"));
                    this.master_key_unlock_prompt_pending = true;
                } else {
                    tracing::info!("{}", t!("HomeSession.first_use_setup_master_key"));
                }

                // 在恢复主密钥后再加载连接，避免解密阶段出现空密码
                this.load_connections(cx);

                // 会话恢复可能早于密钥恢复完成而跳过自动同步，这里补一次；
                // 反方向（会话恢复晚于密钥恢复）由 try_restore_session 自己判断。
                if key_restored && this.current_user.is_some() {
                    this.trigger_sync(cx);
                }

                cx.notify();
            });
        })
        .detach();

        // 尝试恢复登录会话
        page.try_restore_session(cx);

        // 订阅全局连接事件，当连接创建/更新时刷新列表并自动同步
        if let Some(notifier) = get_notifier(cx) {
            cx.subscribe(
                &notifier,
                |this, _, event: &ConnectionDataEvent, cx| match event {
                    ConnectionDataEvent::ConnectionCreated { connection } => {
                        // 立即将新连接添加到列表，避免异步加载的时序问题
                        this.connections.push(connection.clone());
                        cx.notify();
                        // 然后异步重新加载以确保数据一致性
                        this.load_connections(cx);
                        // 如果已登录且密钥已解锁，自动触发同步
                        if this.current_user.is_some() && crypto::has_master_key() {
                            tracing::info!(
                                "{}",
                                t!("HomeSession.connection_data_changed_auto_sync")
                            );
                            this.trigger_sync(cx);
                        }
                    }
                    ConnectionDataEvent::ConnectionUpdated { connection } => {
                        // 立即更新列表中的连接，避免异步加载的时序问题
                        if let Some(pos) =
                            this.connections.iter().position(|c| c.id == connection.id)
                        {
                            this.connections[pos] = connection.clone();
                        } else {
                            // 如果找不到，添加到列表
                            this.connections.push(connection.clone());
                        }
                        cx.notify();
                        // 然后异步重新加载以确保数据一致性
                        this.load_connections(cx);
                        // 如果已登录且密钥已解锁，自动触发同步
                        if this.current_user.is_some() && crypto::has_master_key() {
                            tracing::info!(
                                "{}",
                                t!("HomeSession.connection_data_changed_auto_sync")
                            );
                            this.trigger_sync(cx);
                        }
                    }
                    ConnectionDataEvent::ConnectionDeleted { connection_id } => {
                        // 立即从列表中移除连接
                        this.connections.retain(|c| c.id != Some(*connection_id));
                        cx.notify();
                        // 然后异步重新加载以确保数据一致性
                        this.load_connections(cx);
                        // 如果已登录且密钥已解锁，自动触发同步
                        if this.current_user.is_some() && crypto::has_master_key() {
                            tracing::info!(
                                "{}",
                                t!("HomeSession.connection_data_changed_auto_sync")
                            );
                            this.trigger_sync(cx);
                        }
                    }
                    ConnectionDataEvent::WorkspaceCreated { .. }
                    | ConnectionDataEvent::WorkspaceUpdated { .. }
                    | ConnectionDataEvent::WorkspaceDeleted { .. } => {
                        this.load_workspaces(cx);
                        // 如果已登录且密钥已解锁，自动触发同步
                        if this.current_user.is_some() && crypto::has_master_key() {
                            tracing::info!(
                                "{}",
                                t!("HomeSession.workspace_data_changed_auto_sync")
                            );
                            this.trigger_sync(cx);
                        }
                    }
                    ConnectionDataEvent::SchemaChanged { .. } => {
                        // SchemaChanged 由 db_tree_view 处理，此处无需操作
                    }
                },
            )
            .detach();
        }

        page
    }

    fn load_workspaces(&mut self, cx: &mut Context<Self>) {
        let storage = cx.global::<GlobalStorageState>().storage.clone();
        cx.spawn(async move |this, cx: &mut AsyncApp| {
            use one_core::gpui_tokio::Tokio;
            use one_core::storage::WorkspaceRepository;
            use one_core::storage::traits::Repository;

            // 同步 SQLite 查询放到 tokio 线程池，避免阻塞 UI 线程
            // （WAL 模式下单次查询虽快，但写锁竞争时 busy_timeout 可达 5 秒）。
            let result = Tokio::spawn_result(cx, async move {
                let repo = storage
                    .get::<WorkspaceRepository>()
                    .ok_or_else(|| anyhow::anyhow!("WorkspaceRepository not found"))?;
                repo.list()
            })
            .await;

            match result {
                Ok(workspaces) => {
                    _ = this.update(cx, |this, cx| {
                        this.workspaces = workspaces;
                        this.workspaces_loaded = true;
                        cx.notify();
                    });
                }
                Err(e) => {
                    tracing::error!("Task join error: {}", e);
                }
            }
        })
        .detach();
    }

    fn load_connections(&mut self, cx: &mut Context<Self>) {
        // 主密钥仍在后台恢复：此时「无密钥」不代表锁定，等恢复完成后再统一加载。
        if self.master_key_restore_pending {
            return;
        }

        if self.saved_connections_locked() {
            tracing::warn!("{}", t!("HomeSession.master_key_locked_postpone_load"));
            self.connections.clear();
            cx.notify();
            return;
        }

        let storage = cx.global::<GlobalStorageState>().storage.clone();
        cx.spawn(async move |this, cx: &mut AsyncApp| {
            use one_core::gpui_tokio::Tokio;
            use one_core::storage::ConnectionRepository;
            use one_core::storage::traits::Repository;

            // 同步 SQLite 查询 + 逐条参数解密放到 tokio 线程池：
            // 连接数较多时解密本身即是毫秒级 CPU 占用，不应占用 UI 线程。
            let result = Tokio::spawn_result(cx, async move {
                let repo = storage
                    .get::<ConnectionRepository>()
                    .ok_or_else(|| anyhow::anyhow!("ConnectionRepository not found"))?;
                repo.list()
            })
            .await;

            match result {
                Ok(connections) => {
                    _ = this.update(cx, |this, cx| {
                        this.connections = connections;
                        this.connections_loaded = true;
                        cx.notify();
                    });
                }
                Err(e) => {
                    tracing::error!("Task join error: {}", e);
                }
            }
        })
        .detach();
    }

    fn refresh_local_home_data(&mut self, cx: &mut Context<Self>) {
        self.load_workspaces(cx);
        self.load_connections(cx);
        let settings = crate::setting_tab::AppSettings::reload_global_from_disk(cx);

        cx.defer(move |cx| {
            let Some(home) = cx.try_global::<crate::omnihub_app::GlobalHomePage>() else {
                return;
            };
            let Some(window_id) = cx.active_window() else {
                return;
            };

            let home_page = home.home_page.clone();
            let _ = cx.update_window(window_id, move |_, window, cx| {
                home_page.update(cx, |home_page, cx| {
                    home_page.apply_app_settings(&settings, window, cx);
                });
            });
        });
    }

    fn maybe_prompt_connection_restore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.connection_restore_prompt_opened
            || !self.workspaces_loaded
            || !self.connections_loaded
        {
            return;
        }

        let Some(snapshot) = self.pending_connection_restore_snapshot.clone() else {
            return;
        };

        // 后台探测完成：拿到 window 后统一决策（空条目跳过，否则打开恢复对话框）。
        if let Some(items) = self.connection_restore_probed_items.take() {
            self.connection_restore_prompt_opened = true;
            let home_page = cx.entity();
            window.defer(cx, move |window, cx| {
                if items.is_empty() {
                    // 避免在 render 阶段直接清理状态，延后到窗口事件循环中执行。
                    let _ = home_page.update(cx, |home, cx| {
                        home.skip_pending_connection_restore(window, cx);
                    });
                } else {
                    open_connection_restore_dialog(home_page, items, window, cx);
                }
            });
            return;
        }

        if self.connection_restore_probe_pending {
            return;
        }

        // PTY 探测包含 socket 连接（最多 3s 重试）与逐会话 500ms 轮询，
        // 放到后台执行，避免首帧渲染被阻塞。
        self.connection_restore_probe_pending = true;
        let mut resolved_items =
            resolve_restore_items(&snapshot, &self.connections, &self.workspaces);
        cx.spawn(async move |this, cx: &mut AsyncApp| {
            let items = smol::unblock(move || {
                crate::connection_restore::probe_pty_sessions(&mut resolved_items);
                resolved_items
            })
            .await;
            _ = this.update(cx, |this, cx| {
                this.connection_restore_probe_pending = false;
                // 恢复流程已被清理（用户已跳过/已恢复）时，丢弃迟到的探测结果。
                if this.pending_connection_restore_snapshot.is_none() {
                    return;
                }
                this.connection_restore_probed_items = Some(items);
                cx.notify();
            });
        })
        .detach();
    }

    /// 仅清理连接恢复快照状态，不涉及标签页操作
    fn clear_connection_restore_state(&mut self) {
        self.pending_connection_restore_snapshot = None;
        self.connection_restore_prompt_opened = false;
        self.connection_restore_probe_pending = false;
        self.connection_restore_probed_items = None;
        crate::connection_restore::clear_pending_connection_restore_snapshot();
    }

    pub(crate) fn skip_pending_connection_restore(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ref snapshot) = self.pending_connection_restore_snapshot {
            self.kill_skipped_pty_sessions(snapshot, None, cx);
        }
        self.clear_connection_restore_state();

        // 跳过时恢复到标签恢复前的原始活动标签
        if let Some(index) = self.saved_active_tab_index {
            self.tab_container
                .update(cx, |tc, cx| tc.set_active_index(index, window, cx));
        }

        cx.notify();
    }

    /// 检查是否存在待处理的连接恢复快照
    pub fn has_pending_connection_restore_snapshot(&self) -> bool {
        self.pending_connection_restore_snapshot.is_some()
    }

    pub(crate) fn set_saved_active_tab_index(&mut self, index: Option<usize>) {
        self.saved_active_tab_index = index;
    }

    pub(crate) fn restore_saved_connection_sessions(
        &mut self,
        selected_snapshot_ids: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(snapshot) = self.pending_connection_restore_snapshot.clone() else {
            return;
        };

        let selected_snapshot_ids = selected_snapshot_ids
            .iter()
            .cloned()
            .collect::<HashSet<_>>();

        self.kill_skipped_pty_sessions(&snapshot, Some(&selected_snapshot_ids), cx);

        let resolved_items = resolve_restore_items(&snapshot, &self.connections, &self.workspaces);

        // 仅清理状态，不涉及标签页操作（避免嵌套 update 导致 panic）
        self.clear_connection_restore_state();

        for item in resolved_items
            .into_iter()
            .filter(|item| selected_snapshot_ids.contains(&item.snapshot_id))
        {
            self.restore_connection_restore_item(item, window, cx);
        }

        cx.notify();
    }

    fn kill_skipped_pty_sessions(
        &self,
        snapshot: &one_core::connection_restore::ConnectionRestoreSnapshot,
        selected_ids: Option<&std::collections::HashSet<String>>,
        cx: &App,
    ) {
        use one_core::connection_restore::ConnectionRestoreKind;
        let session_ids: Vec<String> = snapshot
            .items
            .iter()
            .filter(|item| item.kind == ConnectionRestoreKind::LocalTerminal)
            .filter(|item| selected_ids.map_or(true, |ids| !ids.contains(&item.snapshot_id)))
            .filter_map(|item| item.local_terminal.as_ref()?.pty_session_id.clone())
            .collect();
        if !session_ids.is_empty() {
            // 清理请求需要连接 PTY host（最多 3s 重试），放到后台；失败仍按原语义忽略。
            cx.background_executor()
                .spawn(async move {
                    smol::unblock(move || terminal::kill_detached_sessions(session_ids)).await;
                })
                .detach();
        }
    }

    fn restore_connection_without_session(
        &mut self,
        item: ResolvedConnectionRestoreItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match item.kind {
            ConnectionRestoreKind::LocalTerminal => {
                let _ = item.local_terminal;
                self.open_local_terminal(None, "home", window, cx);
            }
            ConnectionRestoreKind::SshTerminal => {
                if let Some(connection) = item.connection {
                    self.open_ssh_terminal(connection, window, cx);
                } else {
                    tracing::warn!("{}", t!("HomeRestore.ssh_missing_connection"));
                }
            }
            ConnectionRestoreKind::SerialTerminal => {
                // 串口功能已移除，存量记录跳过恢复
                tracing::info!("{}", t!("HomeRestore.serial_skipped_removed"));
            }
            ConnectionRestoreKind::Sftp => {
                if let Some(connection) = item.connection {
                    self.open_sftp_view(connection, window, cx);
                } else {
                    tracing::warn!("{}", t!("HomeRestore.sftp_missing_connection"));
                }
            }
            ConnectionRestoreKind::Database => {
                if let Some(connection) = item.connection {
                    self.add_item_to_tab(&connection, None, window, cx);
                } else {
                    tracing::warn!("{}", t!("HomeRestore.database_missing_connection"));
                }
            }
            ConnectionRestoreKind::DatabaseWorkspace => {
                if let Some(connection) = item.connection {
                    self.add_item_to_tab(&connection, item.workspace, window, cx);
                } else {
                    tracing::warn!(
                        "{}",
                        t!("HomeRestore.database_workspace_missing_connection")
                    );
                }
            }
            ConnectionRestoreKind::Redis => {
                if let Some(connection) = item.connection {
                    self.open_redis_tab(connection, None, window, cx);
                } else {
                    tracing::warn!("{}", t!("HomeRestore.redis_missing_connection"));
                }
            }
            ConnectionRestoreKind::RedisWorkspace => {
                if let Some(connection) = item.connection {
                    self.open_redis_tab(connection, item.workspace, window, cx);
                } else {
                    tracing::warn!("{}", t!("HomeRestore.redis_workspace_missing_connection"));
                }
            }
            ConnectionRestoreKind::MongoDb => {
                if let Some(connection) = item.connection {
                    self.open_mongodb_tab(connection, None, window, cx);
                } else {
                    tracing::warn!("{}", t!("HomeRestore.mongodb_missing_connection"));
                }
            }
            ConnectionRestoreKind::MongoDbWorkspace => {
                if let Some(connection) = item.connection {
                    self.open_mongodb_tab(connection, item.workspace, window, cx);
                } else {
                    tracing::warn!("{}", t!("HomeRestore.mongodb_workspace_missing_connection"));
                }
            }
        }
    }

    fn restore_connection_restore_item(
        &mut self,
        item: ResolvedConnectionRestoreItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !AppSettings::global(cx).restore_session_content {
            self.restore_connection_without_session(item, window, cx);
            return;
        }

        let ResolvedConnectionRestoreItem {
            kind,
            connection,
            workspace,
            active_connection_id,
            local_terminal,
            ssh_terminal,
            ..
        } = item;

        match kind {
            ConnectionRestoreKind::LocalTerminal => {
                if let Some(local_terminal) = local_terminal {
                    self.restore_local_terminal(local_terminal, window, cx);
                } else {
                    tracing::warn!("{}", t!("HomeRestore.local_terminal_missing_state"));
                }
            }
            ConnectionRestoreKind::SshTerminal => {
                if let Some(connection) = connection {
                    self.open_ssh_terminal_with_state(
                        connection,
                        ssh_terminal.as_ref(),
                        window,
                        cx,
                    );
                } else {
                    tracing::warn!("{}", t!("HomeRestore.ssh_missing_connection"));
                }
            }
            ConnectionRestoreKind::SerialTerminal => {
                // 串口功能已移除，存量记录跳过恢复
                tracing::info!("{}", t!("HomeRestore.serial_skipped_removed"));
            }
            ConnectionRestoreKind::Sftp => {
                if let Some(connection) = connection {
                    self.open_sftp_view(connection, window, cx);
                } else {
                    tracing::warn!("{}", t!("HomeRestore.sftp_missing_connection"));
                }
            }
            ConnectionRestoreKind::Database => {
                if let Some(connection) = connection {
                    self.restore_database_tab(
                        &connection,
                        None,
                        false,
                        active_connection_id,
                        window,
                        cx,
                    );
                } else {
                    tracing::warn!("{}", t!("HomeRestore.database_missing_connection"));
                }
            }
            ConnectionRestoreKind::DatabaseWorkspace => {
                if let Some(connection) = connection {
                    self.restore_database_tab(
                        &connection,
                        workspace,
                        true,
                        active_connection_id,
                        window,
                        cx,
                    );
                } else {
                    tracing::warn!(
                        "{}",
                        t!("HomeRestore.database_workspace_missing_connection")
                    );
                }
            }
            ConnectionRestoreKind::Redis => {
                if let Some(connection) = connection {
                    self.restore_redis_tab(
                        connection,
                        None,
                        false,
                        active_connection_id,
                        window,
                        cx,
                    );
                } else {
                    tracing::warn!("{}", t!("HomeRestore.redis_missing_connection"));
                }
            }
            ConnectionRestoreKind::RedisWorkspace => {
                if let Some(connection) = connection {
                    self.restore_redis_tab(
                        connection,
                        workspace,
                        true,
                        active_connection_id,
                        window,
                        cx,
                    );
                } else {
                    tracing::warn!("{}", t!("HomeRestore.redis_workspace_missing_connection"));
                }
            }
            ConnectionRestoreKind::MongoDb => {
                if let Some(connection) = connection {
                    self.restore_mongodb_tab(
                        connection,
                        None,
                        false,
                        active_connection_id,
                        window,
                        cx,
                    );
                } else {
                    tracing::warn!("{}", t!("HomeRestore.mongodb_missing_connection"));
                }
            }
            ConnectionRestoreKind::MongoDbWorkspace => {
                if let Some(connection) = connection {
                    self.restore_mongodb_tab(
                        connection,
                        workspace,
                        true,
                        active_connection_id,
                        window,
                        cx,
                    );
                } else {
                    tracing::warn!("{}", t!("HomeRestore.mongodb_workspace_missing_connection"));
                }
            }
        }
    }

    fn queue_pending_cloud_deletion(
        storage: &one_core::storage::StorageManager,
        cloud_id: Option<&str>,
        entity_type: &str,
    ) {
        let Some(cloud_id) = cloud_id else {
            return;
        };

        let Some(pending_repo) = storage.get::<PendingCloudDeletionRepository>() else {
            tracing::error!(
                "{}",
                t!(
                    "HomeCloudDeletion.entity_pending_missing_repo",
                    entity = entity_type
                )
            );
            return;
        };

        match pending_repo.add(cloud_id, entity_type) {
            Ok(()) => {
                tracing::info!(
                    "{}",
                    t!(
                        "HomeCloudDeletion.entity_pending_registered",
                        entity = entity_type,
                        cloud_id = cloud_id
                    )
                );
            }
            Err(error) => {
                tracing::error!(
                    "{}",
                    t!(
                        "HomeCloudDeletion.entity_pending_failed",
                        entity = entity_type,
                        cloud_id = cloud_id,
                        error = error.to_string()
                    )
                );
            }
        }
    }

    fn queue_pending_workspace_deletion(
        storage: &one_core::storage::StorageManager,
        workspace: &Workspace,
        affected_connections: &[StoredConnection],
    ) {
        let Some(cloud_id) = workspace.cloud_id.as_deref() else {
            return;
        };

        let Some(pending_repo) = storage.get::<PendingCloudDeletionRepository>() else {
            tracing::error!("{}", t!("HomeCloudDeletion.workspace_pending_missing_repo"));
            return;
        };

        let metadata = PendingCloudDeletionMetadata {
            workspace_local_id: workspace.id,
            affected_connection_ids: affected_connections
                .iter()
                .filter_map(|connection| connection.id)
                .collect(),
        };

        match pending_repo.add_with_context(
            cloud_id,
            "workspace",
            workspace.last_synced_at,
            Some(&metadata),
        ) {
            Ok(()) => {
                tracing::info!(
                    "{}",
                    t!(
                        "HomeCloudDeletion.workspace_pending_registered",
                        cloud_id = cloud_id
                    )
                );
            }
            Err(error) => {
                tracing::error!(
                    "{}",
                    t!(
                        "HomeCloudDeletion.workspace_pending_failed",
                        cloud_id = cloud_id,
                        error = error.to_string()
                    )
                );
            }
        }
    }

    fn clear_auth_related_state(&mut self, cx: &mut Context<Self>) {
        self.current_user = None;
        self.logging_in = false;
        self.auth_error = None;
        self.cloud_error = None;
        self.sync_feedback = None;
        self.pending_conflicts.clear();
        self.syncing = false;
        self.sync_requested = false;
        GlobalCurrentUser::set_user(None, cx);

        if let Ok(mut service) = self.cloud_sync_service.write() {
            service.logout();
        } else {
            tracing::warn!("{}", t!("HomeAuth.sync_server_url_lock_lost"));
        }

        cx.notify();
    }

    pub(crate) fn handle_auth_state_cleared(&mut self, cx: &mut Context<Self>) {
        self.clear_auth_related_state(cx);
    }

    pub(crate) fn handle_auth_state_restored(&mut self, user: UserInfo, cx: &mut Context<Self>) {
        self.current_user = Some(user.clone());
        self.logging_in = false;
        self.auth_error = None;
        self.cloud_error = None;
        GlobalCurrentUser::set_user(Some(user), cx);
        cx.notify();
    }

    pub(crate) fn handle_sync_server_url_changed(&mut self, cx: &mut Context<Self>) {
        self.clear_auth_related_state(cx);
    }

    fn set_sync_feedback(&mut self, level: SyncFeedbackLevel, message: impl Into<String>) {
        self.sync_feedback = Some(SyncFeedback {
            level,
            message: message.into(),
        });
    }

    fn summarize_sync_result(result: &one_core::cloud_sync::SyncResult) -> SyncFeedback {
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

    fn build_conflict_resolution_feedback(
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

    fn push_sync_notification(feedback: &SyncFeedback, cx: &mut Context<Self>) {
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

    fn github_gist_vault(settings: &AppSettings, cx: &App) -> Option<Arc<dyn BlobVault>> {
        let gist_cfg = settings.gist_config.as_ref()?;
        if gist_cfg.client_id.is_empty() {
            return None;
        }

        let mut vault = GithubGistVault::new(cx.http_client());
        if let Some(gist_id) = gist_cfg.gist_id.clone().filter(|id| !id.is_empty()) {
            vault = vault.with_gist_id(gist_id);
        }
        if let Some(tokens) = gist_cfg.tokens.clone() {
            vault = vault.with_tokens(tokens);
        }

        Some(Arc::new(vault))
    }

    fn google_drive_vault(settings: &AppSettings, cx: &App) -> Option<Arc<dyn BlobVault>> {
        let gd_cfg = settings.google_drive_config.as_ref()?;
        if gd_cfg.client_id.is_empty() || gd_cfg.client_secret.is_empty() {
            return None;
        }

        let vault = GoogleDriveVault::new(cx.http_client());
        let vault: Arc<GoogleDriveVault> = if let Some(tokens) = gd_cfg.tokens.clone() {
            vault.with_tokens(tokens)
        } else {
            Arc::new(vault)
        };
        if let Some(folder_id) = gd_cfg.folder_id.clone() {
            let wrapped = (*vault).with_folder_id(folder_id);
            return Some(wrapped);
        }
        Some(vault)
    }

    fn onedrive_vault(settings: &AppSettings, cx: &App) -> Option<Arc<dyn BlobVault>> {
        let od_cfg = settings.onedrive_config.as_ref()?;
        if od_cfg.client_id.is_empty() {
            return None;
        }

        let inner = OneDriveVault::new(cx.http_client());
        if let Some(tokens) = od_cfg.tokens.clone() {
            Some(inner.with_tokens(tokens))
        } else {
            Some(Arc::new(inner))
        }
    }

    /// 触发云端同步
    ///
    /// 使用 SyncEngine 执行同步，包括：
    /// 1. 检查密钥状态，如果未解锁则自动弹出输入对话框
    /// 2. 计算同步计划（上传、下载、冲突检测）
    /// 3. 执行同步操作
    /// 4. 更新本地状态
    fn trigger_sync(&mut self, cx: &mut Context<Self>) {
        let backend_type = AppSettings::global(cx).sync_backend_type.clone();

        // sync_server 后端需要校验 URL 和登录状态
        if backend_type == "sync_server" {
            if !self.auth_service.has_valid_sync_server_url() {
                let message = t!("Home.sync_server_url_required").to_string();
                self.cloud_error = Some(message.clone());
                self.set_sync_feedback(SyncFeedbackLevel::Warning, message);
                if let Some(feedback) = &self.sync_feedback {
                    Self::push_sync_notification(feedback, cx);
                }
                cx.notify();
                return;
            }

            if self.current_user.is_none() {
                let message = t!("Home.cloud_need_login").to_string();
                self.cloud_error = Some(message.clone());
                self.set_sync_feedback(SyncFeedbackLevel::Warning, message);
                if let Some(feedback) = &self.sync_feedback {
                    Self::push_sync_notification(feedback, cx);
                }
                cx.notify();
                return;
            }
        }

        if !self.pending_conflicts.is_empty() {
            let message = t!(
                "Home.conflict_tooltip",
                count = self.pending_conflicts.len()
            )
            .to_string();
            self.cloud_error = Some(message.clone());
            self.set_sync_feedback(SyncFeedbackLevel::Warning, message);
            if let Some(feedback) = &self.sync_feedback {
                Self::push_sync_notification(feedback, cx);
            }
            cx.notify();
            return;
        }

        let storage = cx.global::<GlobalStorageState>().storage.clone();
        Self::spawn_sync_decrypt_health_log(
            &storage,
            t!("HomeSync.scene_routine_sync").to_string(),
            cx,
        );

        if self.syncing {
            self.sync_requested = true;
            return;
        }

        self.syncing = true;
        self.sync_requested = false;
        self.cloud_error = None;
        self.set_sync_feedback(SyncFeedbackLevel::Info, t!("Home.syncing").to_string());
        cx.notify();

        let cloud_client = self.auth_service.cloud_client();
        let sync_service = self.cloud_sync_service.clone();

        if let Some(user) = &self.current_user {
            if let Ok(mut service) = sync_service.write() {
                service.set_logged_in(user.id.clone());
            } else {
                tracing::warn!("{}", t!("HomeAuth.sync_service_lock_lost"));
            }
        }

        // 创建同步引擎
        let settings = AppSettings::global(cx);
        let backend_type = settings.sync_backend_type.clone();
        let backend = one_core::cloud_sync::create_backend(&backend_type);
        // 6.1：旧版明文 bundle 显式迁移信任开关（默认关闭）
        let allow_legacy_bundle_migration = settings.sync_allow_legacy_bundle_migration;
        let engine = match backend_type.as_str() {
            "github_gist" => {
                let vault = Self::github_gist_vault(&settings, cx);
                SyncEngine::new(cloud_client, sync_service, storage)
                    .with_backend(backend)
                    .with_opt_blob_vault(vault)
            }
            "google_drive" => {
                let vault = Self::google_drive_vault(&settings, cx);
                SyncEngine::new(cloud_client, sync_service, storage)
                    .with_backend(backend)
                    .with_opt_blob_vault(vault)
            }
            "onedrive" => {
                let vault = Self::onedrive_vault(&settings, cx);
                SyncEngine::new(cloud_client, sync_service, storage)
                    .with_backend(backend)
                    .with_opt_blob_vault(vault)
            }
            "webdav" => SyncEngine::new(cloud_client, sync_service, storage).with_backend(backend),
            _ => SyncEngine::new(cloud_client, sync_service, storage).with_backend(backend),
        }
        .with_allow_legacy_bundle_migration(allow_legacy_bundle_migration);

        cx.spawn(async move |this, cx: &mut AsyncApp| {
            let result = engine.sync().await;

            _ = this.update(cx, |this, cx| {
                this.syncing = false;
                let sync_requested = this.sync_requested;
                match result {
                    Ok(stats) => {
                        let feedback = Self::summarize_sync_result(&stats);
                        tracing::info!(
                            "{}",
                            t!(
                                "HomeSync.trace_sync_completed",
                                uploaded = stats.uploaded,
                                downloaded = stats.downloaded,
                                conflicts = stats.conflicts.len()
                            )
                        );
                        this.cloud_error = None;

                        // 如果有冲突，保存并显示冲突解决对话框
                        if !stats.conflicts.is_empty() {
                            tracing::warn!(
                                "{}",
                                t!(
                                    "HomeSync.trace_sync_has_conflicts",
                                    count = stats.conflicts.len()
                                )
                            );
                            this.pending_conflicts = stats.conflicts;
                        }

                        // 如果有错误，显示第一个错误
                        if !stats.errors.is_empty() {
                            this.cloud_error = Some(stats.errors.join("; "));
                        }

                        this.sync_feedback = Some(feedback.clone());
                        Self::push_sync_notification(&feedback, cx);

                        // 刷新首页本地数据，确保部分失败时界面仍与已落库数据一致
                        this.refresh_local_home_data(cx);
                    }
                    Err(e) => {
                        tracing::error!(
                            "{}",
                            t!("HomeSync.trace_sync_failed", error = e.to_string())
                        );
                        let message = format!("{}：{}", t!("Home.sync_failed"), e);
                        this.cloud_error = Some(e.to_string());
                        this.set_sync_feedback(SyncFeedbackLevel::Error, message);
                        if let Some(feedback) = &this.sync_feedback {
                            Self::push_sync_notification(feedback, cx);
                        }
                    }
                }
                if sync_requested && this.pending_conflicts.is_empty() && this.cloud_error.is_none()
                {
                    this.sync_requested = false;
                    this.trigger_sync(cx);
                } else {
                    this.sync_requested = false;
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 同步前记录本地连接解密状态，用于提示哪些连接会被引擎按连接粒度跳过。
    ///
    /// 该检查会全表扫描并逐条试解密，连接数多时是百毫秒级 CPU 开销，
    /// 因此放到后台线程执行，不占用 UI 线程。
    fn spawn_sync_decrypt_health_log(
        storage: &one_core::storage::StorageManager,
        scene: String,
        cx: &mut Context<Self>,
    ) {
        let storage = storage.clone();
        cx.background_spawn(async move {
            let Some(repo) = storage.get::<ConnectionRepository>() else {
                tracing::warn!(
                    "{}",
                    t!("HomeSync.trace_decryption_health_no_repo", scene = scene)
                );
                return;
            };
            match repo.list_sync_decrypt_failures() {
                Ok(failures) if !failures.is_empty() => {
                    let preview = failures
                        .iter()
                        .take(5)
                        .map(|(id, name)| format!("{}:{}", id, name))
                        .collect::<Vec<_>>()
                        .join(", ");
                    tracing::warn!(
                        "{}",
                        t!(
                            "HomeSync.trace_decryption_health_header",
                            count = failures.len(),
                            preview = preview
                        )
                    );
                }
                Ok(_) => {}
                Err(e) => {
                    tracing::warn!(
                        "{}",
                        t!(
                            "HomeSync.trace_decryption_health_failed",
                            scene = scene,
                            error = e.to_string()
                        )
                    );
                }
            }
        })
        .detach();
    }

    /// 显示冲突解决对话框
    fn show_conflict_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending_conflicts.is_empty() {
            return;
        }

        let conflicts = self.pending_conflicts.clone();
        let view = cx.entity().clone();

        // 为每个冲突创建默认策略（使用建议的策略）
        let mut default_strategies = std::collections::HashMap::new();
        for conflict in &conflicts {
            let suggested = match conflict.conflict_type {
                one_core::cloud_sync::ConflictType::BothModified => ConflictResolution::KeepBoth,
                one_core::cloud_sync::ConflictType::LocalDeletedCloudModified => {
                    ConflictResolution::UseCloud
                }
                one_core::cloud_sync::ConflictType::LocalModifiedCloudDeleted => {
                    ConflictResolution::UseLocal
                }
            };
            default_strategies.insert(conflict.cloud.id.clone(), suggested);
        }

        // 创建策略选择状态
        let strategies = cx.new(|_| default_strategies);

        // 构造全选按钮：当前所有冲突均为该策略时高亮，点击批量写入
        fn select_all_button(
            strategies: Entity<HashMap<String, ConflictResolution>>,
            all_ids: &[String],
            cx: &mut App,
            resolution: ConflictResolution,
            id_str: &'static str,
            label: String,
        ) -> Button {
            let all_set = {
                let map = strategies.read(cx);
                !all_ids.is_empty() && all_ids.iter().all(|id| map.get(id) == Some(&resolution))
            };
            let ids = all_ids.to_vec();
            Button::new(ElementId::Name(id_str.into()))
                .label(label)
                .with_variant(if all_set {
                    ButtonVariant::Primary
                } else {
                    ButtonVariant::Ghost
                })
                .xsmall()
                .on_click(move |_, _, cx| {
                    strategies.update(cx, |s, cx| {
                        for id in &ids {
                            s.insert(id.clone(), resolution);
                        }
                        cx.notify();
                    });
                })
        }

        window.open_dialog(cx, move |dialog, _window, cx| {
            let conflicts_count = conflicts.len();
            let conflict_items: Vec<AnyElement> = conflicts
                .iter()
                .map(|conflict| {
                    let local_name = conflict.local.name.clone();
                    let conflict_type = format!("{}", conflict.conflict_type);
                    let cloud_id = conflict.cloud.id.clone();
                    let strategies_clone = strategies.clone();

                    // 获取当前选择的策略
                    let current_strategy = strategies
                        .read(cx)
                        .get(&cloud_id)
                        .copied()
                        .unwrap_or(ConflictResolution::UseCloud);

                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .p_3()
                        .bg(gpui::hsla(0.0, 0.0, 0.5, 0.1))
                        .rounded_md()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(format!("📄 {}", local_name)),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(gpui::hsla(0.0, 0.0, 0.5, 1.0))
                                .child(
                                    t!("Home.sync_conflict_type", conflict_type = conflict_type)
                                        .to_string(),
                                ),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .mt_2()
                                .child(
                                    Button::new(ElementId::Name(
                                        format!("use_cloud_{}", cloud_id).into(),
                                    ))
                                    .label(t!("Home.sync_conflict_use_cloud"))
                                    .with_variant(
                                        if current_strategy == ConflictResolution::UseCloud {
                                            ButtonVariant::Primary
                                        } else {
                                            ButtonVariant::Ghost
                                        },
                                    )
                                    .xsmall()
                                    .on_click({
                                        let cloud_id = cloud_id.clone();
                                        let strategies = strategies_clone.clone();
                                        move |_, _, cx| {
                                            strategies.update(cx, |s, cx| {
                                                s.insert(
                                                    cloud_id.clone(),
                                                    ConflictResolution::UseCloud,
                                                );
                                                cx.notify();
                                            });
                                        }
                                    }),
                                )
                                .child(
                                    Button::new(ElementId::Name(
                                        format!("use_local_{}", cloud_id).into(),
                                    ))
                                    .label(t!("Home.sync_conflict_use_local"))
                                    .with_variant(
                                        if current_strategy == ConflictResolution::UseLocal {
                                            ButtonVariant::Primary
                                        } else {
                                            ButtonVariant::Ghost
                                        },
                                    )
                                    .xsmall()
                                    .on_click({
                                        let cloud_id = cloud_id.clone();
                                        let strategies = strategies_clone.clone();
                                        move |_, _, cx| {
                                            strategies.update(cx, |s, cx| {
                                                s.insert(
                                                    cloud_id.clone(),
                                                    ConflictResolution::UseLocal,
                                                );
                                                cx.notify();
                                            });
                                        }
                                    }),
                                )
                                .child(
                                    Button::new(ElementId::Name(
                                        format!("keep_both_{}", cloud_id).into(),
                                    ))
                                    .label(t!("Home.sync_conflict_keep_both"))
                                    .with_variant(
                                        if current_strategy == ConflictResolution::KeepBoth {
                                            ButtonVariant::Primary
                                        } else {
                                            ButtonVariant::Ghost
                                        },
                                    )
                                    .xsmall()
                                    .on_click({
                                        let strategies = strategies_clone.clone();
                                        move |_, _, cx| {
                                            strategies.update(cx, |s, cx| {
                                                s.insert(
                                                    cloud_id.clone(),
                                                    ConflictResolution::KeepBoth,
                                                );
                                                cx.notify();
                                            });
                                        }
                                    }),
                                ),
                        )
                        .into_any_element()
                })
                .collect();

            let view_clone = view.clone();
            let strategies_for_ok = strategies.clone();

            // 全选操作栏：一键将所有冲突设为同一策略（置于滚动容器外，常驻可见）
            let all_cloud_ids: Vec<String> = conflicts.iter().map(|c| c.cloud.id.clone()).collect();

            let select_all_bar = h_flex()
                .gap_2()
                .justify_end()
                .pb_2()
                .border_b_1()
                .border_color(gpui::hsla(0.0, 0.0, 0.5, 0.15))
                .child(
                    div()
                        .text_xs()
                        .text_color(gpui::hsla(0.0, 0.0, 0.5, 0.8))
                        .child(t!("Home.sync_conflict_select_all_label").to_string()),
                )
                .child(select_all_button(
                    strategies.clone(),
                    &all_cloud_ids,
                    cx,
                    ConflictResolution::UseCloud,
                    "select_all_cloud",
                    t!("Home.sync_conflict_select_all_cloud").to_string(),
                ))
                .child(select_all_button(
                    strategies.clone(),
                    &all_cloud_ids,
                    cx,
                    ConflictResolution::UseLocal,
                    "select_all_local",
                    t!("Home.sync_conflict_select_all_local").to_string(),
                ))
                .child(select_all_button(
                    strategies.clone(),
                    &all_cloud_ids,
                    cx,
                    ConflictResolution::KeepBoth,
                    "select_all_both",
                    t!("Home.sync_conflict_select_all_both").to_string(),
                ));

            dialog
                .title(
                    t!("Home.sync_conflict_dialog_title", count = conflicts_count)
                        .to_string()
                        .into_any_element(),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .child(select_all_bar)
                        .child(
                            div()
                                .id("conflict_items")
                                .flex()
                                .flex_col()
                                .gap_3()
                                .max_h(px(400.0))
                                .overflow_y_scroll()
                                .children(conflict_items)
                                .into_any_element(),
                        )
                        .into_any_element(),
                )
                .confirm()
                .button_props(
                    gpui_component::dialog::DialogButtonProps::default()
                        .ok_text(t!("Home.sync_conflict_apply_strategy")),
                )
                .on_ok(move |_event, _window, cx| {
                    let selected_strategies = strategies_for_ok.read(cx).clone();
                    view_clone.update(cx, |this, cx| {
                        this.resolve_conflicts_individually(selected_strategies, cx);
                    });
                    true
                })
        });
    }

    /// 使用单独的策略解决每个冲突
    fn resolve_conflicts_individually(
        &mut self,
        strategies: std::collections::HashMap<String, ConflictResolution>,
        cx: &mut Context<Self>,
    ) {
        if self.pending_conflicts.is_empty() {
            return;
        }

        tracing::info!(
            "{}",
            t!(
                "HomeSync.trace_resolve_individual",
                count = self.pending_conflicts.len()
            )
        );

        if self.syncing {
            self.sync_requested = true;
            return;
        }

        let conflicts = self.pending_conflicts.clone();
        let cloud_client = self.auth_service.cloud_client();
        let sync_service = self.cloud_sync_service.clone();

        if let Some(user) = &self.current_user {
            if let Ok(mut service) = sync_service.write() {
                service.set_logged_in(user.id.clone());
            } else {
                tracing::warn!("{}", t!("HomeAuth.conflict_service_lock_lost"));
            }
        }

        let storage = cx.global::<GlobalStorageState>().storage.clone();
        Self::spawn_sync_decrypt_health_log(
            &storage,
            t!("HomeSync.scene_individual_conflict").to_string(),
            cx,
        );
        self.syncing = true;
        self.sync_requested = false;
        self.cloud_error = None;
        cx.notify();

        // 创建同步引擎（复用同步设置的 blob vault 配置）
        let settings = AppSettings::global(cx);
        let backend_type = settings.sync_backend_type.clone();
        let backend = one_core::cloud_sync::create_backend(&backend_type);
        // 6.1：旧版明文 bundle 显式迁移信任开关（默认关闭）
        let allow_legacy_bundle_migration = settings.sync_allow_legacy_bundle_migration;
        let engine = match backend_type.as_str() {
            "github_gist" => {
                let vault = Self::github_gist_vault(&settings, cx);
                SyncEngine::new(cloud_client, sync_service, storage)
                    .with_backend(backend)
                    .with_opt_blob_vault(vault)
            }
            "google_drive" => {
                let vault = Self::google_drive_vault(&settings, cx);
                SyncEngine::new(cloud_client, sync_service, storage)
                    .with_backend(backend)
                    .with_opt_blob_vault(vault)
            }
            "onedrive" => {
                let vault = Self::onedrive_vault(&settings, cx);
                SyncEngine::new(cloud_client, sync_service, storage)
                    .with_backend(backend)
                    .with_opt_blob_vault(vault)
            }
            "webdav" => SyncEngine::new(cloud_client, sync_service, storage).with_backend(backend),
            _ => SyncEngine::new(cloud_client, sync_service, storage).with_backend(backend),
        }
        .with_allow_legacy_bundle_migration(allow_legacy_bundle_migration);

        cx.spawn(async move |this, cx: &mut AsyncApp| {
            // 使用策略映射应用冲突解决方案
            let result = engine
                .apply_conflict_resolutions(conflicts, strategies)
                .await;

            _ = this.update(cx, |this, cx| {
                this.syncing = false;
                let sync_requested = this.sync_requested;
                match result {
                    Ok(stats) => {
                        let feedback = Self::build_conflict_resolution_feedback(&stats);
                        if stats.errors.is_empty() && stats.conflicts.is_empty() {
                            tracing::info!("{}", t!("HomeSync.trace_resolve_completed"));
                            this.pending_conflicts.clear();
                        } else {
                            tracing::warn!(
                                "{}",
                                t!(
                                    "HomeSync.trace_resolve_partial",
                                    remaining = stats.conflicts.len(),
                                    errors = stats.errors.len()
                                )
                            );
                            this.pending_conflicts = stats.conflicts.clone();
                        }
                        this.cloud_error = if stats.errors.is_empty() {
                            None
                        } else {
                            Some(stats.errors.join("; "))
                        };
                        this.sync_feedback = Some(feedback.clone());
                        Self::push_sync_notification(&feedback, cx);
                        this.refresh_local_home_data(cx);
                    }
                    Err(e) => {
                        tracing::error!(
                            "{}",
                            t!("HomeSync.trace_resolve_failed", error = e.to_string())
                        );
                        let message = format!("{}：{}", t!("Home.sync_failed"), e);
                        this.cloud_error = Some(e.to_string());
                        this.set_sync_feedback(SyncFeedbackLevel::Error, message);
                        if let Some(feedback) = &this.sync_feedback {
                            Self::push_sync_notification(feedback, cx);
                        }
                    }
                }
                if sync_requested && this.pending_conflicts.is_empty() && this.cloud_error.is_none()
                {
                    this.sync_requested = false;
                    this.trigger_sync(cx);
                } else {
                    this.sync_requested = false;
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ========================================================================
    // 用户认证
    // ========================================================================

    /// 尝试从本地存储恢复会话
    fn try_restore_session(&mut self, cx: &mut Context<Self>) {
        let auth = self.auth_service.clone();
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            if let Some(user) = auth.try_restore_session().await {
                _ = this.update(cx, |this, cx| {
                    this.current_user = Some(user.clone());
                    // 更新全局用户状态
                    GlobalCurrentUser::set_user(Some(user.clone()), cx);

                    cx.notify();

                    // 如果密钥已解锁，自动触发同步
                    if crypto::has_master_key() {
                        tracing::info!("{}", t!("HomeSession.restored_session_auto_sync"));
                        this.trigger_sync(cx);
                    }
                });
            }
        })
        .detach();
    }

    /// 使用邮箱密码登录或注册
    /// 显示登录对话框
    fn show_login_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.auth_service.has_valid_sync_server_url() {
            let message = self.auth_service.sync_server_url_required_message();
            let view = cx.entity();
            window.open_dialog(cx, move |dialog, _window, _cx| {
                let view_for_ok = view.clone();
                dialog
                    .title(t!("Common.settings").to_string())
                    .child(message.clone().into_any_element())
                    .alert()
                    .on_ok(move |_, window, cx| {
                        _ = view_for_ok.update(cx, |this, cx| {
                            this.add_settings_tab(window, cx);
                        });
                        true
                    })
            });
            return;
        }

        // 引导用户前往设置页面的同步分组完成登录
        self.add_settings_tab(window, cx);
    }

    fn confirm_edit_connection(
        &mut self,
        conn_id: i64,
        conn_name: String,
        db_type: Option<DatabaseType>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 外部驱动已移除：存量 External 连接不可编辑，仅可删除
        if db_type == Some(DatabaseType::External) {
            window.push_notification(t!("Home.external_driver_unsupported").to_string(), cx);
            return;
        }

        let is_active = cx.global::<ActiveConnections>().is_active(conn_id);

        if is_active {
            window.open_dialog(cx, move |dialog, _window, _cx| {
                dialog
                    .title(t!("Connection.in_use_title").to_string().into_any_element())
                    .child(
                        t!("Connection.in_use_cannot_edit", conn_name = conn_name)
                            .to_string()
                            .into_any_element(),
                    )
                    .alert()
            });
        } else if let Some(db_type) = db_type {
            self.editing_connection_id = Some(conn_id);
            self.show_connection_form(db_type, window, cx);
        }
    }

    fn confirm_delete_connection(
        &mut self,
        conn_id: i64,
        conn_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_active = cx.global::<ActiveConnections>().is_active(conn_id);
        let view = cx.entity().clone();

        if is_active {
            window.open_dialog(cx, move |dialog, _window, _cx| {
                dialog
                    .title(t!("Connection.in_use_title").to_string().into_any_element())
                    .child(
                        t!("Connection.in_use_cannot_delete", conn_name = conn_name)
                            .to_string()
                            .into_any_element(),
                    )
                    .alert()
            });
        } else {
            window.open_dialog(cx, move |dialog, _window, _cx| {
                let view_clone = view.clone();
                dialog
                    .title(t!("Common.delete").to_string().into_any_element())
                    .child(
                        t!("Connection.delete_confirm", conn_name = conn_name)
                            .to_string()
                            .into_any_element(),
                    )
                    .confirm()
                    .on_ok(move |_, _, cx| {
                        let _ = view_clone.update(cx, |this, cx| {
                            this.delete_connection(conn_id, cx);
                        });
                        true
                    })
            });
        }
    }

    fn duplicate_connection_and_open_editor(
        &mut self,
        source: &StoredConnection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 外部驱动已移除：存量 External 连接不可复制（复制后也无法打开编辑器）
        let is_external_database = source.connection_type == ConnectionType::Database
            && matches!(
                source.to_db_connection().map(|p| p.database_type),
                Ok(DatabaseType::External)
            );
        if is_external_database {
            window.push_notification(t!("Home.external_driver_unsupported").to_string(), cx);
            return;
        }

        if !self.ensure_master_key_ready_for_new_connection(window, cx) {
            return;
        }

        let storage = cx.global::<GlobalStorageState>().storage.clone();
        let Some(repo) = storage.get::<ConnectionRepository>() else {
            window.open_dialog(cx, move |dialog, _window, _cx| {
                dialog
                    .title(t!("Common.error_info").to_string().into_any_element())
                    .child(
                        t!(
                            "Home.duplicate_connection_failed",
                            error = t!("HomeStatus.connection_repository_missing").to_string()
                        )
                        .to_string()
                        .into_any_element(),
                    )
                    .alert()
            });
            return;
        };

        let mut duplicated = source.clone();
        duplicated.id = None;
        duplicated.sort_order = None;
        duplicated.cloud_id = None;
        duplicated.last_synced_at = None;
        duplicated.created_at = None;
        duplicated.updated_at = None;
        duplicated.owner_id = self
            .current_user
            .as_ref()
            .map(|user| user.id.clone())
            .or_else(|| source.owner_id.clone());

        match repo.insert(&mut duplicated) {
            Ok(_) => {
                self.connections.push(duplicated.clone());
                self.selected_connection_id = duplicated.id;
                self.load_connections(cx);
                cx.notify();
                self.open_existing_connection_editor(duplicated, window, cx);
            }
            Err(error) => {
                let error_message = t!(
                    "Home.duplicate_connection_failed",
                    error = error.to_string()
                )
                .to_string();
                window.open_dialog(cx, move |dialog, _window, _cx| {
                    dialog
                        .title(t!("Common.error_info").to_string().into_any_element())
                        .child(error_message.clone().into_any_element())
                        .alert()
                });
            }
        }
    }

    fn open_existing_connection_editor(
        &mut self,
        connection: StoredConnection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match connection.connection_type {
            ConnectionType::SshSftp => {
                let config = SshFormWindowConfig {
                    editing_connection: Some(connection),
                    workspaces: self.workspaces.clone(),
                };

                open_popup_window(
                    window,
                    PopupWindowOptions::new(t!("SSH.edit").to_string()).size(700.0, 650.0),
                    move |window, cx| cx.new(|cx| SshFormWindow::new(config, window, cx)),
                    cx,
                );
            }
            ConnectionType::Database => {
                let Some(db_type) = connection.to_db_connection().ok().map(|p| p.database_type)
                else {
                    window.open_dialog(cx, move |dialog, _window, _cx| {
                        dialog
                            .title(t!("Common.error_info").to_string().into_any_element())
                            .child(
                                t!(
                                    "Home.duplicate_connection_failed",
                                    error = t!("HomeStatus.database_type_unrecognized").to_string()
                                )
                                .to_string()
                                .into_any_element(),
                            )
                            .alert()
                    });
                    return;
                };

                let config = ConnectionFormWindowConfig {
                    db_type,
                    editing_connection: Some(connection),
                    workspaces: self.workspaces.clone(),
                };

                open_popup_window(
                    window,
                    PopupWindowOptions::new(
                        t!("Connection.edit", db_type = db_type.as_str()).to_string(),
                    )
                    .size(700.0, 650.0),
                    move |window, cx| cx.new(|cx| ConnectionFormWindow::new(config, window, cx)),
                    cx,
                );
            }
            ConnectionType::Redis => {
                let config = RedisFormWindowConfig {
                    editing_connection: Some(connection),
                    workspaces: self.workspaces.clone(),
                    ssh_connections: self
                        .connections
                        .iter()
                        .filter(|connection| connection.connection_type == ConnectionType::SshSftp)
                        .cloned()
                        .collect(),
                };

                open_popup_window(
                    window,
                    PopupWindowOptions::new(t!("Connection.edit", db_type = "Redis").to_string())
                        .size(700.0, 650.0),
                    move |window, cx| cx.new(|cx| RedisFormWindow::new(config, window, cx)),
                    cx,
                );
            }
            ConnectionType::MongoDB => {
                let config = MongoFormWindowConfig {
                    editing_connection: Some(connection),
                    workspaces: self.workspaces.clone(),
                };

                open_popup_window(
                    window,
                    PopupWindowOptions::new(t!("Connection.edit", db_type = "MongoDB").to_string())
                        .size(700.0, 520.0),
                    move |window, cx| cx.new(|cx| MongoFormWindow::new(config, window, cx)),
                    cx,
                );
            }
            ConnectionType::PortForwarding => {
                let ssh_connections = self
                    .connections
                    .iter()
                    .filter(|connection| connection.connection_type == ConnectionType::SshSftp)
                    .cloned()
                    .collect();
                let config = PortForwardingFormWindowConfig {
                    editing_connection: Some(connection),
                    ssh_connections,
                    workspaces: self.workspaces.clone(),
                };

                open_popup_window(
                    window,
                    PopupWindowOptions::new(t!("PortForwarding.edit").to_string())
                        .size(700.0, 520.0),
                    move |window, cx| {
                        cx.new(|cx| PortForwardingFormWindow::new(config, window, cx))
                    },
                    cx,
                );
            }
            ConnectionType::Rdp => {
                let config = RemoteDesktopFormWindowConfig {
                    protocol: RemoteDesktopProtocol::Rdp,
                    editing_connection: Some(connection),
                    workspaces: self.workspaces.clone(),
                };
                open_popup_window(
                    window,
                    PopupWindowOptions::new(
                        t!("RemoteDesktopForm.title_edit", protocol = "RDP").to_string(),
                    )
                    .size(700.0, 560.0),
                    move |window, cx| cx.new(|cx| RemoteDesktopFormWindow::new(config, window, cx)),
                    cx,
                );
            }
            ConnectionType::Vnc => {
                let config = RemoteDesktopFormWindowConfig {
                    protocol: RemoteDesktopProtocol::Vnc,
                    editing_connection: Some(connection),
                    workspaces: self.workspaces.clone(),
                };
                open_popup_window(
                    window,
                    PopupWindowOptions::new(
                        t!("RemoteDesktopForm.title_edit", protocol = "VNC").to_string(),
                    )
                    .size(700.0, 560.0),
                    move |window, cx| cx.new(|cx| RemoteDesktopFormWindow::new(config, window, cx)),
                    cx,
                );
            }
            _ => {}
        }
    }

    fn delete_connection(&mut self, conn_id: i64, cx: &mut Context<Self>) {
        let storage = cx.global::<GlobalStorageState>().storage.clone();

        let cloud_id = self
            .connections
            .iter()
            .find(|c| c.id == Some(conn_id))
            .and_then(|c| c.cloud_id.clone());

        cx.spawn(async move |this, cx: &mut AsyncApp| {
            use one_core::gpui_tokio::Tokio;
            use one_core::storage::traits::Repository;

            // 同步 SQLite 写放到 tokio 线程池：写锁竞争时 busy_timeout 可达 5 秒，
            // 不能占用 UI 线程。
            let storage_for_task = storage.clone();
            let result = Tokio::spawn_result(cx, async move {
                let repo = storage_for_task
                    .get::<ConnectionRepository>()
                    .ok_or_else(|| anyhow::anyhow!("ConnectionRepository not found"))?;
                repo.delete(conn_id)
            })
            .await;

            match result {
                Ok(_) => {
                    Self::queue_pending_cloud_deletion(&storage, cloud_id.as_deref(), "connection");
                    _ = this.update(cx, |this, cx| {
                        this.connections.retain(|c| c.id != Some(conn_id));
                        if this.selected_connection_id == Some(conn_id) {
                            this.selected_connection_id = None;
                        }
                        emit_connection_event(
                            ConnectionDataEvent::ConnectionDeleted {
                                connection_id: conn_id,
                            },
                            cx,
                        );
                        cx.notify();
                    });
                }
                Err(_e) => {
                    tracing::error!("{}", t!("HomeSession.connection_repo_not_found"));
                }
            }
        })
        .detach();
    }

    pub(crate) fn show_connection_quick_open(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.ensure_master_key_ready_for_saved_connections(window, cx) {
            return;
        }

        let parent = cx.entity();
        let connections = self.connections.clone();
        let list = cx.new(|cx| {
            let mut delegate = ConnectionQuickOpenDelegate::new(parent);
            delegate.update_items(&connections);
            ListState::new(delegate, window, cx).searchable(true)
        });

        let list_for_focus = list.clone();
        window.open_dialog(cx, move |dialog, _window, cx| {
            dialog
                .title(t!("HomeOpenConnection.title").to_string())
                .w(px(520.0))
                .child(
                    v_flex().gap_2().child(
                        List::new(&list)
                            .w_full()
                            .max_h(px(360.0))
                            .p(px(8.0))
                            .bg(cx.theme().list)
                            .border_1()
                            .border_color(cx.theme().border)
                            .rounded(cx.theme().radius),
                    ),
                )
                .alert()
                .button_props(
                    gpui_component::dialog::DialogButtonProps::default()
                        .ok_text(t!("Common.close")),
                )
        });
        // 将焦点设置到 List 搜索框，使上下键和 Enter 键可用
        list_for_focus.update(cx, |state, cx| {
            state.focus(window, cx);
        });
    }

    pub(crate) fn show_new_connection_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editing_connection_id = None;

        if !self.ensure_master_key_ready_for_new_connection(window, cx) {
            return;
        }

        let parent = cx.entity();
        let parent_window = window.window_handle();
        open_popup_window(
            window,
            PopupWindowOptions::new(t!("Home.new_connection").to_string()).size(1100.0, 700.0),
            move |win, app| {
                app.new(|app| NewConnectionWindow::new(parent, parent_window, win, app))
            },
            cx,
        );
    }

    pub(crate) fn open_connection_from_quick(
        &mut self,
        connection: &StoredConnection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.ensure_master_key_ready_for_saved_connections(window, cx) {
            return;
        }

        let workspace = connection
            .workspace_id
            .and_then(|id| self.workspaces.iter().find(|w| w.id == Some(id)).cloned());
        let strategy = build_connection_open_strategy(connection.clone(), workspace);
        strategy.open(self, window, cx);
        cx.notify();
    }

    pub(crate) fn handle_save_workspace(
        &mut self,
        workspace_id: Option<i64>,
        name: String,
        cx: &mut Context<Self>,
    ) {
        let storage = cx.global::<GlobalStorageState>().storage.clone();
        let editing_id = workspace_id;

        let mut workspace = if let Some(id) = editing_id {
            // 编辑模式：从现有工作区更新
            let mut ws = self
                .workspaces
                .iter()
                .find(|w| w.id == Some(id))
                .cloned()
                .unwrap_or_else(|| Workspace::new(name.clone()));
            ws.name = name;
            ws
        } else {
            // 新建模式
            Workspace::new(name)
        };

        let editing_id_for_task = editing_id;
        cx.spawn(async move |this, cx| {
            use one_core::gpui_tokio::Tokio;
            use one_core::storage::traits::Repository;

            // 同步 SQLite 写放到 tokio 线程池，避免 UI 线程在写锁竞争时阻塞。
            let result = Tokio::spawn_result(cx, async move {
                let repo = storage
                    .get::<WorkspaceRepository>()
                    .ok_or_else(|| anyhow::anyhow!("WorkspaceRepository not found"))?;

                if editing_id_for_task.is_some() {
                    repo.update(&mut workspace)?;
                } else {
                    repo.insert(&mut workspace)?;
                }

                Ok(workspace)
            })
            .await;

            match result {
                Ok(workspace) => {
                    _ = this.update(cx, |this, cx| {
                        let workspace_id = workspace.id.unwrap_or(0);
                        if let Some(editing_id) = editing_id {
                            if let Some(pos) = this
                                .workspaces
                                .iter()
                                .position(|w| w.id == Some(editing_id))
                            {
                                this.workspaces[pos] = workspace;
                            }
                            emit_connection_event(
                                ConnectionDataEvent::WorkspaceUpdated { workspace_id },
                                cx,
                            );
                        } else {
                            this.workspaces.push(workspace);
                            emit_connection_event(
                                ConnectionDataEvent::WorkspaceCreated { workspace_id },
                                cx,
                            );
                        }
                        // 兜底触发一次自动同步，避免当前页对自身工作区事件未回流时漏同步。
                        if this.current_user.is_some() && crypto::has_master_key() {
                            tracing::info!("{}", t!("HomeSession.workspace_saved_auto_sync"));
                            this.trigger_sync(cx);
                        }
                        cx.notify();
                    });
                }
                Err(e) => {
                    tracing::error!(
                        "{}",
                        t!("HomeSession.workspace_save_failed", error = e.to_string())
                    );
                }
            }
        })
        .detach();
    }

    pub(crate) fn delete_workspace(
        &mut self,
        workspace_id: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let workspace = self
            .workspaces
            .iter()
            .find(|w| w.id == Some(workspace_id))
            .cloned();
        let Some(workspace) = workspace else {
            return;
        };
        let workspace_name = workspace.name.clone();
        let workspace_connections: Vec<StoredConnection> = self
            .connections
            .iter()
            .filter(|connection| connection.workspace_id == Some(workspace_id))
            .cloned()
            .collect();

        let view = cx.entity().clone();
        if workspace_connections.is_empty() {
            window.open_dialog(cx, move |dialog, _window, _cx| {
                let view_clone = view.clone();
                dialog
                    .title(t!("Workspace.delete").to_string().into_any_element())
                    .child(
                        t!("Workspace.delete_confirm", workspace_name = workspace_name)
                            .to_string()
                            .into_any_element(),
                    )
                    .confirm()
                    .on_ok(move |_, _window, cx| {
                        let _ = view_clone.update(cx, |this, cx| {
                            this.handle_delete_workspace(workspace_id, cx);
                        });
                        true
                    })
            });
            return;
        }

        window.open_dialog(cx, move |dialog, _window, _cx| {
            let view_for_confirm = view.clone();
            dialog
                .title(t!("Workspace.delete").to_string().into_any_element())
                .child(
                    v_flex().gap_2().child(
                        t!(
                            "Workspace.delete_has_connections",
                            workspace_name = workspace_name,
                            count = workspace_connections.len()
                        )
                        .to_string()
                        .into_any_element(),
                    ),
                )
                .footer(move |_ok, cancel, window, cx| {
                    vec![
                        cancel(window, cx),
                        Button::new(format!("workspace-delete-{}", workspace_id))
                            .label(t!("Workspace.delete_move_to_unassigned").to_string())
                            .with_variant(ButtonVariant::Primary)
                            .on_click({
                                let view_for_confirm = view_for_confirm.clone();
                                move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let _ = view_for_confirm.update(cx, |this, cx| {
                                        this.handle_delete_workspace(workspace_id, cx);
                                    });
                                }
                            })
                            .into_any_element(),
                    ]
                })
                .overlay_closable(false)
                .close_button(true)
        });
    }

    fn handle_delete_workspace(&mut self, workspace_id: i64, cx: &mut Context<Self>) {
        let storage = cx.global::<GlobalStorageState>().storage.clone();
        let workspace = self
            .workspaces
            .iter()
            .find(|item| item.id == Some(workspace_id))
            .cloned();
        let Some(workspace) = workspace else {
            return;
        };
        let workspace_connections: Vec<StoredConnection> = self
            .connections
            .iter()
            .filter(|connection| connection.workspace_id == Some(workspace_id))
            .cloned()
            .collect();

        cx.spawn(async move |this, cx: &mut AsyncApp| {
            use one_core::gpui_tokio::Tokio;
            use one_core::storage::traits::Repository;

            // 逐条更新连接 + 删除工作区都是同步 SQLite 写，放到 tokio 线程池：
            // 写锁竞争时 busy_timeout 可达 5 秒，不能占用 UI 线程。
            let storage_for_task = storage.clone();
            let connections_for_task = workspace_connections.clone();
            let result = Tokio::spawn_result(cx, async move {
                let connection_repo = storage_for_task
                    .get::<ConnectionRepository>()
                    .ok_or_else(|| anyhow::anyhow!("ConnectionRepository not found"))?;
                let workspace_repo = storage_for_task
                    .get::<WorkspaceRepository>()
                    .ok_or_else(|| anyhow::anyhow!("WorkspaceRepository not found"))?;

                let mut updated_connections = Vec::new();
                for connection in &connections_for_task {
                    let mut updated_connection = connection.clone();
                    updated_connection.workspace_id = None;
                    updated_connection.sort_order = None;
                    connection_repo.update(&updated_connection).map_err(|e| {
                        anyhow::anyhow!(t!(
                            "HomeSession.workspace_delete_move_failed",
                            error = e.to_string()
                        ))
                    })?;
                    updated_connections.push(updated_connection);
                }

                workspace_repo.delete(workspace_id).map_err(|e| {
                    anyhow::anyhow!(t!(
                        "HomeSession.workspace_delete_failed",
                        error = e.to_string()
                    ))
                })?;

                Ok(updated_connections)
            })
            .await;

            let updated_connections = match result {
                Ok(updated_connections) => updated_connections,
                Err(e) => {
                    tracing::error!("{}", e);
                    return;
                }
            };

            Self::queue_pending_workspace_deletion(&storage, &workspace, &workspace_connections);

            _ = this.update(cx, |this, cx| {
                this.workspaces.retain(|w| w.id != Some(workspace_id));
                this.filtered_workspace_ids.remove(&workspace_id);

                for updated_connection in updated_connections {
                    if let Some(position) = this
                        .connections
                        .iter()
                        .position(|connection| connection.id == updated_connection.id)
                    {
                        this.connections[position] = updated_connection.clone();
                    }
                    emit_connection_event(
                        ConnectionDataEvent::ConnectionUpdated {
                            connection: updated_connection,
                        },
                        cx,
                    );
                }

                emit_connection_event(ConnectionDataEvent::WorkspaceDeleted { workspace_id }, cx);
                if this.current_user.is_some() && crypto::has_master_key() {
                    tracing::info!("{}", t!("HomeSession.workspace_deleted_auto_sync"));
                    this.trigger_sync(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn show_connection_form(
        &mut self,
        db_type: DatabaseType,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editing_connection_id.is_none() && !self.is_master_key_ready_for_new_connection() {
            return;
        }

        let editing_conn = self
            .editing_connection_id
            .and_then(|id| self.connections.iter().find(|c| c.id == Some(id)).cloned());

        let config = ConnectionFormWindowConfig {
            db_type,
            editing_connection: editing_conn,
            workspaces: self.workspaces.clone(),
        };

        self.editing_connection_id = None;

        open_popup_window(
            window,
            PopupWindowOptions::new(if config.editing_connection.is_some() {
                t!("Connection.edit", db_type = db_type.as_str()).to_string()
            } else {
                t!("Connection.new", db_type = db_type.as_str()).to_string()
            })
            .size(700.0, 650.0),
            move |window, cx| cx.new(|cx| ConnectionFormWindow::new(config, window, cx)),
            cx,
        );
    }

    pub(crate) fn show_ssh_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing_connection_id.is_none() && !self.is_master_key_ready_for_new_connection() {
            return;
        }

        let editing_conn = self.editing_connection_id.and_then(|id| {
            self.connections
                .iter()
                .find(|c| c.id == Some(id) && c.connection_type == ConnectionType::SshSftp)
                .cloned()
        });

        let config = SshFormWindowConfig {
            editing_connection: editing_conn,
            workspaces: self.workspaces.clone(),
        };

        self.editing_connection_id = None;

        open_popup_window(
            window,
            PopupWindowOptions::new(if config.editing_connection.is_some() {
                t!("SSH.edit").to_string()
            } else {
                t!("SSH.new").to_string()
            })
            .size(700.0, 650.0),
            move |window, cx| cx.new(|cx| SshFormWindow::new(config, window, cx)),
            cx,
        );
    }

    pub(crate) fn show_redis_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing_connection_id.is_none() && !self.is_master_key_ready_for_new_connection() {
            return;
        }

        let editing_conn = self.editing_connection_id.and_then(|id| {
            self.connections
                .iter()
                .find(|c| c.id == Some(id) && c.connection_type == ConnectionType::Redis)
                .cloned()
        });

        let config = RedisFormWindowConfig {
            editing_connection: editing_conn,
            workspaces: self.workspaces.clone(),
            ssh_connections: self
                .connections
                .iter()
                .filter(|connection| connection.connection_type == ConnectionType::SshSftp)
                .cloned()
                .collect(),
        };

        self.editing_connection_id = None;

        open_popup_window(
            window,
            PopupWindowOptions::new(if config.editing_connection.is_some() {
                t!("Connection.edit", db_type = "Redis").to_string()
            } else {
                t!("Connection.new", db_type = "Redis").to_string()
            })
            .size(700.0, 650.0),
            move |window, cx| cx.new(|cx| RedisFormWindow::new(config, window, cx)),
            cx,
        );
    }

    pub(crate) fn show_mongodb_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing_connection_id.is_none() && !self.is_master_key_ready_for_new_connection() {
            return;
        }

        let editing_conn = self.editing_connection_id.and_then(|id| {
            self.connections
                .iter()
                .find(|c| c.id == Some(id) && c.connection_type == ConnectionType::MongoDB)
                .cloned()
        });

        let config = MongoFormWindowConfig {
            editing_connection: editing_conn,
            workspaces: self.workspaces.clone(),
        };

        self.editing_connection_id = None;

        open_popup_window(
            window,
            PopupWindowOptions::new(if config.editing_connection.is_some() {
                t!("Connection.edit", db_type = "MongoDB").to_string()
            } else {
                t!("Connection.new", db_type = "MongoDB").to_string()
            })
            .size(700.0, 520.0),
            move |window, cx| cx.new(|cx| MongoFormWindow::new(config, window, cx)),
            cx,
        );
    }

    pub(crate) fn show_port_forwarding_form(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editing_connection_id.is_none() && !self.is_master_key_ready_for_new_connection() {
            return;
        }

        let editing_connection = self.editing_connection_id.and_then(|id| {
            self.connections
                .iter()
                .find(|c| c.id == Some(id) && c.connection_type == ConnectionType::PortForwarding)
                .cloned()
        });
        let ssh_connections = self
            .connections
            .iter()
            .filter(|connection| connection.connection_type == ConnectionType::SshSftp)
            .cloned()
            .collect();

        let config = PortForwardingFormWindowConfig {
            editing_connection,
            ssh_connections,
            workspaces: self.workspaces.clone(),
        };

        self.editing_connection_id = None;

        open_popup_window(
            window,
            PopupWindowOptions::new(if config.editing_connection.is_some() {
                t!("PortForwarding.edit").to_string()
            } else {
                t!("PortForwarding.new").to_string()
            })
            .size(700.0, 520.0),
            move |window, cx| cx.new(|cx| PortForwardingFormWindow::new(config, window, cx)),
            cx,
        );
    }

    pub(crate) fn show_remote_desktop_form(
        &mut self,
        protocol: RemoteDesktopProtocol,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editing_connection_id.is_none() && !self.is_master_key_ready_for_new_connection() {
            return;
        }
        let connection_type = protocol.connection_type();
        let editing_connection = self.editing_connection_id.and_then(|id| {
            self.connections
                .iter()
                .find(|c| c.id == Some(id) && c.connection_type == connection_type)
                .cloned()
        });
        let config = RemoteDesktopFormWindowConfig {
            protocol,
            editing_connection,
            workspaces: self.workspaces.clone(),
        };
        self.editing_connection_id = None;
        open_popup_window(
            window,
            PopupWindowOptions::new(if config.editing_connection.is_some() {
                t!("RemoteDesktopForm.title_edit", protocol = protocol.label()).to_string()
            } else {
                t!("RemoteDesktopForm.title_new", protocol = protocol.label()).to_string()
            })
            .size(700.0, 560.0),
            move |window, cx| cx.new(|cx| RemoteDesktopFormWindow::new(config, window, cx)),
            cx,
        );
    }

    pub(crate) fn open_port_forwarding(
        &mut self,
        connection: StoredConnection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let connection_name = connection.name.clone();
        let Some(connection_id) = connection.id else {
            window.push_notification(
                t!(
                    "Home.port_forwarding_failed",
                    name = connection_name,
                    error = "missing connection id".to_string()
                )
                .to_string(),
                cx,
            );
            return;
        };
        let params = match connection.to_port_forwarding_params() {
            Ok(params) => params,
            Err(error) => {
                window.push_notification(
                    t!(
                        "Home.port_forwarding_failed",
                        name = connection_name,
                        error = error.to_string()
                    )
                    .to_string(),
                    cx,
                );
                return;
            }
        };
        let Some(ssh_connection) = self
            .connections
            .iter()
            .find(|conn| conn.id == Some(params.ssh_connection_id))
            .cloned()
        else {
            window.push_notification(t!("Home.port_forwarding_missing_ssh").to_string(), cx);
            return;
        };

        enum StartRequest {
            Local(LocalForwardingRequest),
            Dynamic(DynamicForwardingRequest),
        }

        let request = match params.kind {
            one_core::storage::PortForwardingKind::Local => {
                build_local_forwarding_request(&connection, &ssh_connection)
                    .map(StartRequest::Local)
            }
            one_core::storage::PortForwardingKind::Dynamic => {
                build_dynamic_forwarding_request(&connection, &ssh_connection)
                    .map(StartRequest::Dynamic)
            }
        };
        let request = match request {
            Ok(request) => request,
            Err(error) => {
                window.push_notification(
                    t!(
                        "Home.port_forwarding_failed",
                        name = connection_name,
                        error = error.to_string()
                    )
                    .to_string(),
                    cx,
                );
                return;
            }
        };

        let runtime = std::sync::Arc::clone(&self.port_forwarding_runtime);
        cx.spawn(async move |_this, cx: &mut AsyncApp| {
            let result = {
                let mut runtime = runtime.lock().await;
                match request {
                    StartRequest::Local(request) => {
                        runtime.start_local(connection_id, request).await
                    }
                    StartRequest::Dynamic(request) => {
                        runtime.start_dynamic(connection_id, request).await
                    }
                }
            };
            if result.is_ok() {
                let _ = cx.update(|cx| {
                    cx.global_mut::<ActiveConnections>().add(connection_id);
                });
            }
            let message = match result {
                Ok(local_addr) => t!(
                    "Home.port_forwarding_started",
                    name = connection_name,
                    addr = local_addr.to_string()
                )
                .to_string(),
                Err(error) => t!(
                    "Home.port_forwarding_failed",
                    name = connection_name,
                    error = error.to_string()
                )
                .to_string(),
            };
            let _ = cx.update(|cx| {
                if let Some(window_id) = cx.active_window() {
                    let _ = cx.update_window(window_id, |_, window, cx| {
                        window.push_notification(message.clone(), cx);
                    });
                }
            });
        })
        .detach();
    }

    pub(crate) fn ensure_master_key_ready_for_new_connection(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_master_key_ready_for_new_connection() {
            return true;
        }

        self.show_encryption_key_dialog(window, cx);
        false
    }

    pub(crate) fn is_master_key_ready_for_new_connection(&self) -> bool {
        crypto::has_master_key()
    }

    fn ensure_master_key_ready_for_saved_connections(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.saved_connections_locked() {
            return true;
        }

        self.show_encryption_key_dialog(window, cx);
        false
    }

    fn saved_connections_locked(&self) -> bool {
        crypto::has_repo_password_set() && !crypto::has_master_key()
    }

    fn show_encryption_key_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.master_key_dialog_open {
            return;
        }
        self.master_key_dialog_open = true;

        let view = cx.entity();
        let has_password_set = crypto::has_repo_password_set();
        let has_key_in_memory = crypto::has_master_key();
        let is_first_setup = !has_password_set;
        let is_change_mode = has_password_set && has_key_in_memory;
        // S2 后：主密钥不再长期驻留静态变量；raw_master_key_for_sync 内部已 fallback
        // 到 key_storage 后端读取，无需在调用方再做二次回退。
        let initial_master_key = crypto::raw_master_key_for_sync();

        let key_input = cx.new(|cx| {
            let mut state = InputState::new(window, cx)
                .placeholder(t!("Encryption.repo_password_placeholder"))
                .masked(true);

            if let Some(ref value) = initial_master_key {
                // 预填到 UI：转成 SharedString 避免生命周期问题。
                // 注意：这里会有一次 String 副本（S2 接受，因为仅 UI 预填路径，
                // 不参与加解密数据通路）。
                state = state.default_value(SharedString::new(value.to_string()));
            }

            state
        });

        let error_message = cx.new(|_| Option::<String>::None);

        let key_input_for_ok = key_input.clone();
        let error_msg_for_ok = error_message.clone();

        let key_input_for_render = key_input.clone();
        let error_msg_for_render = error_message.clone();

        let dialog_title = if is_first_setup {
            t!("Encryption.set_repo_password")
        } else if is_change_mode {
            t!("Encryption.change_repo_password")
        } else {
            t!("Encryption.unlock_repo_password")
        };

        window.open_dialog(cx, move |dialog, _window, cx| {
            let key_input_ok = key_input_for_ok.clone();
            let error_msg_ok = error_msg_for_ok.clone();

            dialog
                .title(dialog_title.to_string())
                .width(px(450.))
                .confirm()
                .on_ok(move |_, _window, cx| {
                    let input_key = key_input_ok.read(cx).text().to_string();

                    if input_key.is_empty() {
                        error_msg_ok.update(cx, |msg, cx| {
                            *msg = Some(t!("Encryption.key_empty").to_string());
                            cx.notify();
                        });
                        return false;
                    }

                    if is_first_setup {
                        crypto::set_master_key(&input_key);
                        return true;
                    }

                    if is_change_mode {
                        let old_key = match crypto::raw_master_key_for_sync() {
                            Some(key) if !key.is_empty() => key.to_string(),
                            _ => {
                                error_msg_ok.update(cx, |msg, cx| {
                                    *msg = Some(t!("Encryption.password_incorrect").to_string());
                                    cx.notify();
                                });
                                return false;
                            }
                        };

                        if input_key != old_key {
                            match crypto::change_master_key(&old_key, &input_key, &input_key) {
                                Ok(()) => {
                                    let storage = cx.global::<GlobalStorageState>().storage.clone();
                                    // 重加密全部连接 = 逐条解密 + 重加密 + DB 写，
                                    // 连接数多时是秒级开销，放到 tokio 线程池执行。
                                    let error_msg_for_task = error_msg_ok.clone();
                                    cx.spawn(async move |cx| {
                                        use one_core::gpui_tokio::Tokio;

                                        let result =
                                            Tokio::spawn_result(cx, async move {
                                                re_encrypt_all_connections(&storage)
                                            })
                                            .await;
                                        match result {
                                            Ok(count) => {
                                                tracing::info!(
                                                    "{}",
                                                    t!(
                                                        "HomeSession.re_encrypt_local_connections_succeeded",
                                                        count = count
                                                    )
                                                );
                                            }
                                            Err(e) => {
                                                tracing::error!(
                                                    "{}",
                                                    t!(
                                                        "HomeSession.re_encrypt_local_connections_failed",
                                                        error = e.to_string()
                                                    )
                                                );
                                                cx.update(|cx| {
                                                    error_msg_for_task.update(cx, |msg, cx| {
                                                        *msg = Some(e.to_string());
                                                        cx.notify();
                                                    });
                                                });
                                            }
                                        }
                                    })
                                    .detach();
                                }
                                Err(e) => {
                                    error_msg_ok.update(cx, |msg, cx| {
                                        *msg = Some(e.to_string());
                                        cx.notify();
                                    });
                                    return false;
                                }
                            }
                        }

                        return true;
                    }

                    match crypto::verify_and_set_master_key(&input_key) {
                        Ok(()) => true,
                        Err(_) => {
                            error_msg_ok.update(cx, |msg, cx| {
                                *msg = Some(t!("Encryption.password_incorrect").to_string());
                                cx.notify();
                            });
                            false
                        }
                    }
                })
                .on_close({
                    let view_for_sync = view.clone();
                    move |_window, _result, cx| {
                        view_for_sync.update(cx, |this, cx| {
                            this.master_key_dialog_open = false;
                            if crypto::has_master_key() {
                                // A1：主密钥就绪后对存量明文敏感字段做一次性重加密。
                                // 幂等且无版本门（每次解锁都跑）：过渡期内老客户端
                                // 仍可能经云同步把明文写回本地，重复扫描才能收敛。
                                let storage = cx.global::<GlobalStorageState>().storage.clone();
                                match one_core::storage::sensitive_migration::migrate_encrypt_existing_sensitive_fields(&storage) {
                                    Ok((cert_n, conn_n)) => {
                                        tracing::info!(
                                            target: "sensitive_migration",
                                            cert_rows = cert_n,
                                            conn_rows = conn_n,
                                            "A1 敏感字段迁移完成"
                                        );
                                    }
                                    Err(e) => {
                                        // 迁移失败不阻塞解锁流程，下次解锁重试
                                        tracing::error!(
                                            target: "sensitive_migration",
                                            error = %e,
                                            "A1 敏感字段迁移失败"
                                        );
                                    }
                                }
                                // 密钥已就绪后刷新连接列表，修复启动时序导致的空密码回显
                                this.load_connections(cx);
                                if this.current_user.is_some() {
                                    tracing::info!(
                                        "{}",
                                        t!("HomeSession.master_key_unlock_succeeded_auto_sync")
                                    );
                                    this.trigger_sync(cx);
                                }
                            }
                        });
                    }
                })
                .child(
                    v_flex()
                        .gap_4()
                        .p_4()
                        .bg(cx.theme().background)
                        .child(
                            h_flex()
                                .items_center()
                                .gap_3()
                                .child(
                                    div()
                                        .text_sm()
                                        .flex_shrink_0()
                                        .w(px(80.))
                                        .child(t!("Encryption.repo_password_label").to_string()),
                                )
                                .child(Input::new(&key_input_for_render).mask_toggle().w_full()),
                        )
                        .child(
                            v_flex()
                                .gap_2()
                                .child(
                                    div().text_base().font_weight(FontWeight::SEMIBOLD).child(
                                        t!("Encryption.remember_password_title").to_string(),
                                    ),
                                )
                                .child(div().text_sm().child(
                                    t!("Encryption.remember_password_detail_local").to_string(),
                                ))
                                .child(div().text_sm().text_color(cx.theme().warning).child(
                                    t!("Encryption.remember_password_detail_cloud").to_string(),
                                )),
                        )
                        .when_some(error_msg_for_render.read(cx).clone(), |this, msg| {
                            this.child(div().text_sm().text_color(cx.theme().danger).child(msg))
                        }),
                )
        });
    }

    fn render_toolbar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view_for_new_connection = cx.entity();
        let view_for_sort_field = view_for_new_connection.clone();
        let view_for_view_mode = view_for_new_connection.clone();
        let blur_enabled = cx.theme().window_blur_enabled;
        let window_opacity = cx.theme().backdrop_opacity;
        let toolbar_bg = layered_level_surface_color(
            cx.theme().background,
            blur_enabled,
            window_opacity,
            3,
            WindowsSurfaceLayer::ContentSection,
        );
        let workspace_filter_open = self.workspace_filter_open;
        let workspace_filter =
            self.render_workspace_filter_popover(workspace_filter_open, window, cx);
        let sort_field = Self::connection_list_sort_field(cx);
        let sort_order = Self::connection_list_sort_order(cx);
        let view_mode = Self::connection_list_view_mode(cx);

        let is_syncing = self.syncing;
        let is_logged_in = self.current_user.is_some();
        let sync_backend_type = AppSettings::global(cx).sync_backend_type.clone();
        let uses_github_gist = sync_backend_type == "github_gist";
        let can_sync = is_logged_in || uses_github_gist;
        let has_master_key = crypto::has_master_key();
        let has_conflicts = !self.pending_conflicts.is_empty();
        let conflict_count = self.pending_conflicts.len();
        h_flex()
            .gap_3()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .bg(toolbar_bg)
            .items_center()
            // ===== 左侧功能区 =====
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    // 新建连接按钮（主要操作）
                    .child(
                        Button::new("new-connect-button")
                            .icon(IconName::Plus)
                            .primary()
                            .label(t!("Home.new_connection"))
                            .text_color(cx.theme().primary_foreground)
                            .bg(cx.theme().primary)
                            .cursor_pointer()
                            .with_variant(ButtonVariant::Custom(
                                ButtonCustomVariant::new(cx).hover(cx.theme().primary),
                            ))
                            .tooltip(t!("Home.new_connection"))
                            .dropdown_menu(move |menu, window, _cx| {
                                let mut menu = menu
                                    .item(
                                        PopupMenuItem::new(t!("Workspace.label"))
                                            .icon(
                                                IconName::AppsColor.color().with_size(Size::Medium),
                                            )
                                            .on_click(window.listener_for(
                                                &view_for_new_connection,
                                                move |_this, _, window, cx| {
                                                    let parent = cx.entity();
                                                    show_workspace_dialog(
                                                        parent,
                                                        None,
                                                        String::new(),
                                                        window,
                                                        cx,
                                                    );
                                                },
                                            )),
                                    )
                                    .separator()
                                    .item(
                                        PopupMenuItem::new("SSH")
                                            .icon(
                                                IconName::TerminalColor
                                                    .color()
                                                    .with_size(Size::Medium),
                                            )
                                            .on_click(window.listener_for(
                                                &view_for_new_connection,
                                                move |this, _, window, cx| {
                                                    this.editing_connection_id = None;
                                                    this.show_ssh_form(window, cx);
                                                },
                                            )),
                                    )
                                    .item(
                                        PopupMenuItem::new("Terminal")
                                            .icon(
                                                IconName::Terminal
                                                    .mono()
                                                    .text_color(gpui::rgb(0x8b5cf6))
                                                    .with_size(Size::Medium),
                                            )
                                            .on_click(window.listener_for(
                                                &view_for_new_connection,
                                                move |this, _, window, cx| {
                                                    this.add_terminal_tab(window, cx);
                                                },
                                            )),
                                    )
                                    .item(
                                        PopupMenuItem::new("Redis")
                                            .icon(IconName::Redis.color().with_size(Size::Medium))
                                            .on_click(window.listener_for(
                                                &view_for_new_connection,
                                                move |this, _, window, cx| {
                                                    this.editing_connection_id = None;
                                                    this.show_redis_form(window, cx);
                                                },
                                            )),
                                    )
                                    .item(
                                        PopupMenuItem::new("MongoDB")
                                            .icon(IconName::MongoDB.color().with_size(Size::Medium))
                                            .on_click(window.listener_for(
                                                &view_for_new_connection,
                                                move |this, _, window, cx| {
                                                    this.editing_connection_id = None;
                                                    this.show_mongodb_form(window, cx);
                                                },
                                            )),
                                    )
                                    .item(
                                        PopupMenuItem::new(t!("NewConnection.port_forwarding"))
                                            .icon(
                                                IconName::PortForwardingColor
                                                    .color()
                                                    .with_size(Size::Medium),
                                            )
                                            .on_click(window.listener_for(
                                                &view_for_new_connection,
                                                move |this, _, window, cx| {
                                                    this.editing_connection_id = None;
                                                    this.show_port_forwarding_form(window, cx);
                                                },
                                            )),
                                    )
                                    .item(
                                        PopupMenuItem::new(t!("NewConnection.rdp"))
                                            .icon(IconName::Rdp.color().with_size(Size::Medium))
                                            .on_click(window.listener_for(
                                                &view_for_new_connection,
                                                move |this, _, window, cx| {
                                                    this.editing_connection_id = None;
                                                    this.show_remote_desktop_form(
                                                        RemoteDesktopProtocol::Rdp,
                                                        window,
                                                        cx,
                                                    );
                                                },
                                            )),
                                    )
                                    .item(
                                        PopupMenuItem::new(t!("NewConnection.vnc"))
                                            .icon(IconName::Vnc.color().with_size(Size::Medium))
                                            .on_click(window.listener_for(
                                                &view_for_new_connection,
                                                move |this, _, window, cx| {
                                                    this.editing_connection_id = None;
                                                    this.show_remote_desktop_form(
                                                        RemoteDesktopProtocol::Vnc,
                                                        window,
                                                        cx,
                                                    );
                                                },
                                            )),
                                    )
                                    .separator();

                                for db_type in DatabaseType::all() {
                                    let db_type = *db_type;
                                    let label: SharedString = db_type.as_str().to_string().into();
                                    menu = menu.item(
                                        PopupMenuItem::new(label)
                                            .icon(db_type.as_node_icon().with_size(Size::Medium))
                                            .on_click(window.listener_for(
                                                &view_for_new_connection,
                                                move |this, _, window, cx| {
                                                    this.editing_connection_id = None;
                                                    this.show_connection_form(db_type, window, cx);
                                                },
                                            )),
                                    );
                                }

                                menu
                            }),
                    )
                    // 分隔线
                    .child(div().h(px(20.0)).w(px(1.0)).bg(cx.theme().border).mx_1())
                    // 同步按钮
                    .child(
                        Button::new("sync-button")
                            .icon(IconName::Refresh)
                            .label(if is_syncing {
                                t!("Home.syncing").to_string()
                            } else {
                                t!("Home.sync").to_string()
                            })
                            .cursor_pointer()
                            .ghost()
                            .disabled(!can_sync || is_syncing)
                            .tooltip(if !can_sync {
                                t!("Home.cloud_need_login")
                            } else {
                                t!("Home.sync_tooltip")
                            })
                            .on_click(cx.listener(move |this, _, _window, cx| {
                                this.trigger_sync(cx);
                            })),
                    )
                    // 冲突指示器
                    .when(has_conflicts, |this| {
                        this.child(
                            Button::new("conflict-button")
                                .icon(IconName::TriangleAlert)
                                .label(format!("{}", conflict_count))
                                .ghost()
                                .text_color(cx.theme().warning)
                                .tooltip(t!("Home.conflict_tooltip", count = conflict_count))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.show_conflict_dialog(window, cx);
                                })),
                        )
                    })
                    // 主密钥按钮
                    .child(
                        Button::new("encryption-key-button")
                            .icon(IconName::Key)
                            .label(if has_master_key {
                                t!("Encryption.key_unlocked").to_string()
                            } else {
                                t!("Encryption.edit_repo_password").to_string()
                            })
                            .cursor_pointer()
                            .ghost()
                            .when(has_master_key, |btn| btn.text_color(cx.theme().success))
                            .when(!has_master_key, |btn| {
                                btn.text_color(cx.theme().muted_foreground)
                            })
                            .tooltip(if has_master_key {
                                t!("Encryption.key_unlocked_tooltip")
                            } else {
                                t!("Encryption.key_locked_tooltip")
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.show_encryption_key_dialog(window, cx);
                            })),
                    ),
            )
            // ===== 中间弹性空间 =====
            .child(div().flex_1())
            // ===== 右侧操作区 =====
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    // 搜索框
                    .child(
                        Input::new(&self.search_input)
                            .cleanable(true)
                            .w(px(240.0))
                            .refine_style(&app_style::control_style()),
                    )
                    .child(
                        Button::new("connection-sort-field-button")
                            .icon(IconName::ChevronsUpDown)
                            .label(Self::connection_sort_field_label(sort_field))
                            .ghost()
                            .tooltip(t!("Home.sort_field"))
                            .dropdown_menu({
                                let view = view_for_sort_field.clone();
                                move |menu, window, _cx| {
                                    menu.item(
                                        PopupMenuItem::new(t!("Home.sort_by_updated_at"))
                                            .checked(
                                                sort_field == ConnectionListSortField::UpdatedAt,
                                            )
                                            .on_click(window.listener_for(
                                                &view,
                                                move |this, _, _, cx| {
                                                    this.set_connection_list_sort_field(
                                                        ConnectionListSortField::UpdatedAt,
                                                        cx,
                                                    );
                                                },
                                            )),
                                    )
                                    .item(
                                        PopupMenuItem::new(t!("Home.sort_by_created_at"))
                                            .checked(
                                                sort_field == ConnectionListSortField::CreatedAt,
                                            )
                                            .on_click(window.listener_for(
                                                &view,
                                                move |this, _, _, cx| {
                                                    this.set_connection_list_sort_field(
                                                        ConnectionListSortField::CreatedAt,
                                                        cx,
                                                    );
                                                },
                                            )),
                                    )
                                    .item(
                                        PopupMenuItem::new(t!("Home.sort_by_name"))
                                            .checked(sort_field == ConnectionListSortField::Name)
                                            .on_click(window.listener_for(
                                                &view,
                                                move |this, _, _, cx| {
                                                    this.set_connection_list_sort_field(
                                                        ConnectionListSortField::Name,
                                                        cx,
                                                    );
                                                },
                                            )),
                                    )
                                    .item(
                                        PopupMenuItem::new(t!("Home.sort_by_manual"))
                                            .checked(sort_field == ConnectionListSortField::Manual)
                                            .on_click(window.listener_for(
                                                &view,
                                                move |this, _, _, cx| {
                                                    this.set_connection_list_sort_field(
                                                        ConnectionListSortField::Manual,
                                                        cx,
                                                    );
                                                },
                                            )),
                                    )
                                }
                            }),
                    )
                    .child(
                        Button::new("connection-sort-order-button")
                            .icon(match sort_order {
                                ConnectionListSortOrder::Ascending => IconName::SortAscending,
                                ConnectionListSortOrder::Descending => IconName::SortDescending,
                            })
                            .ghost()
                            .tooltip(Self::connection_sort_order_label(sort_order))
                            .disabled(sort_field == ConnectionListSortField::Manual)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_connection_list_sort_order(cx);
                            })),
                    )
                    .child(
                        Button::new("connection-view-mode-button")
                            .icon(match view_mode {
                                ConnectionListViewMode::Card => IconName::Apps,
                                ConnectionListViewMode::List => IconName::Menu,
                            })
                            .cursor_pointer()
                            // .label(Self::connection_list_view_mode_label(view_mode))
                            .ghost()
                            .tooltip(t!("Home.view_mode"))
                            .dropdown_menu({
                                let view = view_for_view_mode.clone();
                                move |menu, window, _cx| {
                                    menu.item(
                                        PopupMenuItem::new(t!("Home.view_mode_card"))
                                            .checked(view_mode == ConnectionListViewMode::Card)
                                            .on_click(window.listener_for(
                                                &view,
                                                move |this, _, _, cx| {
                                                    this.set_connection_list_view_mode(
                                                        ConnectionListViewMode::Card,
                                                        cx,
                                                    );
                                                },
                                            )),
                                    )
                                    .item(
                                        PopupMenuItem::new(t!("Home.view_mode_list"))
                                            .checked(view_mode == ConnectionListViewMode::List)
                                            .on_click(window.listener_for(
                                                &view,
                                                move |this, _, _, cx| {
                                                    this.set_connection_list_view_mode(
                                                        ConnectionListViewMode::List,
                                                        cx,
                                                    );
                                                },
                                            )),
                                    )
                                }
                            }),
                    )
                    // 刷新按钮
                    .child(
                        Button::new("refresh-button")
                            .icon(IconName::Refresh)
                            .cursor_pointer()
                            .ghost()
                            .tooltip(t!("Home.refresh"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.refresh_local_home_data(cx);
                            })),
                    )
                    // 工作区筛选
                    .child(workspace_filter),
            )
    }

    fn render_workspace_filter_popover(
        &mut self,
        open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let view = cx.entity();
        let view_for_select = view.clone();
        let view_for_clear = view.clone();
        let view_for_new = view.clone();

        let list = self.ensure_workspace_filter_list(window, cx);

        let workspaces = &self.workspaces;
        let connections = &self.connections;
        let filtered_ids = &self.filtered_workspace_ids;
        list.update(cx, |state, _cx| {
            state
                .delegate_mut()
                .update_items_with_data(workspaces, connections, filtered_ids);
        });

        let is_all_selected = self.filtered_workspace_ids.is_empty()
            || self.filtered_workspace_ids.len()
                == self.workspaces.iter().filter(|w| w.id.is_some()).count();

        Popover::new("workspace-filter-popover")
            .trigger(
                Button::new("workspace-filter")
                    .icon(IconName::Filter)
                    .tooltip(t!("Workspace.filter")),
            )
            .open(open)
            .on_open_change(cx.listener(|this, open, _, cx| {
                this.workspace_filter_open = *open;
                cx.notify();
            }))
            .content(move |_, _, cx| {
                v_flex()
                    .w(px(280.0))
                    .max_h(px(400.0))
                    .gap_2()
                    .p_2()
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .px_1()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .child({
                                        let view_select = view_for_select.clone();
                                        Checkbox::new("select-all-ws")
                                            .checked(is_all_selected)
                                            .on_click(move |_, _, cx| {
                                                view_select.update(cx, |this, cx| {
                                                    if this.filtered_workspace_ids.is_empty()
                                                        || this.filtered_workspace_ids.len()
                                                            == this
                                                                .workspaces
                                                                .iter()
                                                                .filter(|w| w.id.is_some())
                                                                .count()
                                                    {
                                                        this.clear_workspace_filter(cx);
                                                    } else {
                                                        this.select_all_workspaces(cx);
                                                    }
                                                });
                                            })
                                    })
                                    .child(div().text_sm().child(
                                        t!("Workspace.select_all").to_string().into_any_element(),
                                    )),
                            )
                            .child(
                                h_flex()
                                    .gap_1()
                                    .child({
                                        let view_new = view_for_new.clone();
                                        Button::new("new-workspace-from-filter")
                                            .primary()
                                            .small()
                                            .label(t!("Common.new"))
                                            .on_click(move |_, window, cx| {
                                                show_workspace_dialog(
                                                    view_new.clone(),
                                                    None,
                                                    String::new(),
                                                    window,
                                                    cx,
                                                );
                                            })
                                    })
                                    .child({
                                        let view_clear = view_for_clear.clone();
                                        Button::new("clear-ws-filter")
                                            .ghost()
                                            .small()
                                            .label(t!("Workspace.clear_filter"))
                                            .on_click(move |_, _, cx| {
                                                view_clear.update(cx, |this, cx| {
                                                    this.clear_workspace_filter(cx);
                                                });
                                            })
                                    }),
                            ),
                    )
                    .child(div().border_t_1().border_color(cx.theme().border))
                    .child(
                        List::new(&list)
                            .w_full()
                            .max_h(px(320.0))
                            .p(px(8.))
                            .flex_1()
                            .border_1()
                            .border_color(cx.theme().border)
                            .rounded(cx.theme().radius),
                    )
            })
            .into_any_element()
    }

    fn ensure_workspace_filter_list(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ListState<WorkspaceFilterDelegate>> {
        if let Some(ref list) = self.workspace_filter_list {
            return list.clone();
        }

        let parent = cx.entity();
        let list = cx.new(|cx| {
            ListState::new(WorkspaceFilterDelegate::new(parent), window, cx).searchable(true)
        });
        self.workspace_filter_list = Some(list.clone());
        list
    }

    pub(crate) fn toggle_workspace_filter(&mut self, workspace_id: i64, cx: &mut Context<Self>) {
        if self.filtered_workspace_ids.is_empty() {
            for ws in &self.workspaces {
                if let Some(id) = ws.id {
                    self.filtered_workspace_ids.insert(id);
                }
            }
        }

        if self.filtered_workspace_ids.contains(&workspace_id) {
            self.filtered_workspace_ids.remove(&workspace_id);
        } else {
            self.filtered_workspace_ids.insert(workspace_id);
        }
        cx.notify();
    }

    fn select_all_workspaces(&mut self, cx: &mut Context<Self>) {
        self.filtered_workspace_ids.clear();
        for ws in &self.workspaces {
            if let Some(id) = ws.id {
                self.filtered_workspace_ids.insert(id);
            }
        }
        cx.notify();
    }

    fn clear_workspace_filter(&mut self, cx: &mut Context<Self>) {
        self.filtered_workspace_ids.clear();
        cx.notify();
    }

    fn render_sidebar(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 同步全局用户状态：设置页面登录/登出后，同步本地状态
        let global_user = GlobalCurrentUser::get_user(cx);
        if global_user.is_none() && self.current_user.is_some() {
            self.current_user = None;
        } else if let Some(user) = global_user {
            if self.current_user.is_none() {
                self.current_user = Some(user);
            }
        }

        let blur_enabled = cx.theme().window_blur_enabled;
        let window_opacity = cx.theme().backdrop_opacity;
        let sidebar_bg = layered_level_surface_color(
            cx.theme().sidebar,
            blur_enabled,
            window_opacity,
            2,
            WindowsSurfaceLayer::ContentBase,
        );
        let sidebar_active_bg = layered_level_surface_color(
            cx.theme().list_active,
            blur_enabled,
            window_opacity,
            2,
            WindowsSurfaceLayer::ContentBase,
        );
        let sidebar_hover_bg = layered_level_surface_color(
            cx.theme().sidebar_accent,
            blur_enabled,
            window_opacity,
            2,
            WindowsSurfaceLayer::ContentBase,
        );
        let filter_types = ConnectionType::all();

        v_flex()
            .w(px(160.))
            .h_full()
            .flex_shrink_0()
            .bg(sidebar_bg)
            .border_r_1()
            .border_color(cx.theme().border)
            .child(
                // 侧边栏过滤选项
                v_flex()
                    .flex_1()
                    .w_full()
                    .p_1()
                    // .gap_2()
                    .children(filter_types.into_iter().map(|filter_type| {
                        let is_selected = self.selected_filter == filter_type;
                        let filter_type_clone = filter_type;

                        div()
                            .id(filter_type.label())
                            .flex()
                            .items_center()
                            .gap_3()
                            .w_full()
                            .px_3()
                            .py_1()
                            .cursor_pointer()
                            .rounded_lg()
                            .overflow_hidden()
                            .when(is_selected, |this| {
                                this.bg(sidebar_active_bg)
                                    .border_l_3()
                                    .border_color(cx.theme().list_active_border)
                            })
                            .when(!is_selected, |this| {
                                this.hover(|style| style.bg(sidebar_hover_bg))
                            })
                            .on_click(cx.listener(move |this: &mut HomePage, _, window, cx| {
                                if filter_type_clone == ConnectionType::ChatDB {
                                    this.add_ai_chat_tab(window, cx);
                                    return;
                                }
                                this.selected_filter = filter_type_clone;
                                cx.notify();
                            }))
                            .child(Icon::new(filter_type.icon()).color().with_size(Size::Large))
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(cx.theme().foreground)
                                    .when(is_selected, |this| this.font_weight(FontWeight::MEDIUM))
                                    .child(filter_type.label()),
                            )
                    })),
            )
            .child(
                // 底部区域：设置
                v_flex()
                    .w_full()
                    // .p_4()
                    // .gap_3()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(
                        Button::new("open_settings")
                            .icon(IconName::Settings)
                            .label(t!("Common.settings"))
                            .cursor_pointer()
                            .w_full()
                            .justify_start()
                            .on_click(cx.listener(|this: &mut HomePage, _, window, cx| {
                                this.add_settings_tab(window, cx);
                            })),
                    ),
            )
    }

    fn match_connection_type(&self, conn: &StoredConnection) -> bool {
        match self.selected_filter {
            ConnectionType::All => true,
            filter_type => conn.connection_type == filter_type,
        }
    }

    /// 刷新连接派生数据缓存：移除已删除的连接，重建名称/类型/参数发生变化的连接。
    ///
    /// 每帧重绘前调用一次，指纹比对是纯内存操作，远快于重新解析 `params` JSON。
    fn refresh_connection_render_cache(&mut self) {
        // 复用缓冲区，避免每帧新建 HashSet
        self.live_connection_ids.clear();
        self.live_connection_ids
            .extend(self.connections.iter().filter_map(|conn| conn.id));
        self.connection_render_cache
            .retain(|id, _| self.live_connection_ids.contains(id));

        for conn in self.connections.iter() {
            let Some(id) = conn.id else {
                continue;
            };
            let fingerprint = connection_render_fingerprint(conn);
            let expired = self
                .connection_render_cache
                .get(&id)
                .map(|entry| entry.fingerprint != fingerprint)
                .unwrap_or(true);
            if expired {
                self.connection_render_cache
                    .insert(id, build_connection_render_entry(conn));
            }
        }
    }

    /// 取连接的派生渲染数据；缓存缺失时即时构建。
    ///
    /// 缓存由 [`HomePage::refresh_connection_render_cache`] 在每次重绘前刷新，
    /// 因此这里直接命中即可。
    fn connection_render_entry(&self, conn: &StoredConnection) -> Cow<'_, ConnectionRenderEntry> {
        if let Some(id) = conn.id {
            if let Some(entry) = self.connection_render_cache.get(&id) {
                return Cow::Borrowed(entry);
            }
        }
        Cow::Owned(build_connection_render_entry(conn))
    }

    /// 按 ID 回查连接。
    ///
    /// 渲染期不深拷贝连接对象，需要完整连接数据的交互（打开、复制、编辑）
    /// 在点击时回查即可。
    fn find_connection(&self, id: Option<i64>) -> Option<StoredConnection> {
        let id = id?;
        self.connections
            .iter()
            .find(|conn| conn.id == Some(id))
            .cloned()
    }

    /// 连接搜索匹配。
    ///
    /// `query_lower` 必须已转成小写（调用方在 [`HomePage::render_content_area`] 统一处理），
    /// 缓存中的 `search_fields` 同样已是小写，直接做子串比较即可。
    fn match_connection(&self, conn: &StoredConnection, query_lower: &str) -> bool {
        if query_lower.is_empty() {
            return true;
        }

        // 名称与各类型参数的关键字段已在缓存中转成小写，直接做子串比较
        let entry = self.connection_render_entry(conn);
        entry
            .search_fields
            .iter()
            .any(|field| field.contains(query_lower))
    }

    fn render_content_area(&mut self, cx: &mut Context<Self>) -> AnyElement {
        // 先刷新派生数据缓存，后续渲染直接命中，避免每帧重复解析 `params` JSON
        self.refresh_connection_render_cache();
        let search_query = self.search_query.read(cx).to_lowercase();
        let selected_id = self.selected_connection_id;
        self.render_workspace_view(&search_query, selected_id, cx)
            .into_any_element()
    }

    /// 按当前排序设置对连接排序。
    ///
    /// 只排序引用，不复制连接对象。
    fn sort_connections_for_display<'a>(
        &self,
        mut connections: Vec<&'a StoredConnection>,
        cx: &App,
    ) -> Vec<&'a StoredConnection> {
        let sort_field = Self::connection_list_sort_field(cx);
        let sort_order = Self::connection_list_sort_order(cx);
        connections.sort_by(|a, b| compare_connections(a, b, sort_field, sort_order));
        connections
    }

    fn connection_list_sort_field(cx: &App) -> ConnectionListSortField {
        if cx.has_global::<AppSettings>() {
            AppSettings::global(cx).connection_list_sort_field
        } else {
            ConnectionListSortField::default()
        }
    }

    fn connection_list_sort_order(cx: &App) -> ConnectionListSortOrder {
        if cx.has_global::<AppSettings>() {
            AppSettings::global(cx).connection_list_sort_order
        } else {
            ConnectionListSortOrder::default()
        }
    }

    fn connection_list_view_mode(cx: &App) -> ConnectionListViewMode {
        if cx.has_global::<AppSettings>() {
            AppSettings::global(cx).connection_list_view_mode
        } else {
            ConnectionListViewMode::default()
        }
    }

    fn connection_sort_field_label(sort_field: ConnectionListSortField) -> String {
        match sort_field {
            ConnectionListSortField::Name => t!("Home.sort_by_name").to_string(),
            ConnectionListSortField::CreatedAt => t!("Home.sort_by_created_at").to_string(),
            ConnectionListSortField::Manual => t!("Home.sort_by_manual").to_string(),
            ConnectionListSortField::UpdatedAt => t!("Home.sort_by_updated_at").to_string(),
        }
    }

    fn connection_sort_order_label(sort_order: ConnectionListSortOrder) -> String {
        match sort_order {
            ConnectionListSortOrder::Ascending => t!("Home.sort_order_ascending").to_string(),
            ConnectionListSortOrder::Descending => t!("Home.sort_order_descending").to_string(),
        }
    }

    fn update_connection_list_preferences(
        &mut self,
        update: impl FnOnce(&mut AppSettings),
        cx: &mut Context<Self>,
    ) {
        cx.update_global::<AppSettings, _>(|settings, _| {
            update(settings);
            settings.save();
        });
        cx.notify();
    }

    fn set_connection_list_sort_field(
        &mut self,
        sort_field: ConnectionListSortField,
        cx: &mut Context<Self>,
    ) {
        self.update_connection_list_preferences(
            move |settings| {
                settings.connection_list_sort_field = sort_field;
            },
            cx,
        );
    }

    fn set_connection_list_view_mode(
        &mut self,
        view_mode: ConnectionListViewMode,
        cx: &mut Context<Self>,
    ) {
        self.update_connection_list_preferences(
            move |settings| {
                settings.connection_list_view_mode = view_mode;
            },
            cx,
        );
    }

    fn is_manual_sort_mode(cx: &App) -> bool {
        Self::connection_list_sort_field(cx) == ConnectionListSortField::Manual
    }

    fn clear_manual_drop_preview(&mut self, cx: &mut Context<Self>) {
        let had_preview = self.workspace_drop_preview.take().is_some()
            || self.connection_drop_preview.take().is_some()
            || self.connection_workspace_drop_target.take().is_some();
        if had_preview {
            cx.notify();
        }
    }

    fn update_workspace_drop_preview(
        &mut self,
        target_workspace_id: i64,
        position: ManualInsertPosition,
        cx: &mut Context<Self>,
    ) {
        let next_preview = Some(WorkspaceDropPreview {
            target_workspace_id,
            position,
        });
        if self.workspace_drop_preview == next_preview
            && self.connection_drop_preview.is_none()
            && self.connection_workspace_drop_target.is_none()
        {
            return;
        }

        self.workspace_drop_preview = next_preview;
        self.connection_drop_preview = None;
        self.connection_workspace_drop_target = None;
        cx.notify();
    }

    fn update_connection_drop_preview(
        &mut self,
        workspace_id: Option<i64>,
        target_connection_id: i64,
        position: ManualInsertPosition,
        edge: ManualDropIndicatorEdge,
        cx: &mut Context<Self>,
    ) {
        let next_preview = Some(ConnectionDropPreview {
            workspace_id,
            target_connection_id,
            position,
            edge,
        });
        if self.connection_drop_preview == next_preview
            && self.workspace_drop_preview.is_none()
            && self.connection_workspace_drop_target.is_none()
        {
            return;
        }

        self.connection_drop_preview = next_preview;
        self.workspace_drop_preview = None;
        self.connection_workspace_drop_target = None;
        cx.notify();
    }

    fn update_connection_workspace_drop_target(
        &mut self,
        target_workspace_id: i64,
        cx: &mut Context<Self>,
    ) {
        let next_target = Some(target_workspace_id);
        if self.connection_workspace_drop_target == next_target
            && self.workspace_drop_preview.is_none()
            && self.connection_drop_preview.is_none()
        {
            return;
        }

        self.connection_workspace_drop_target = next_target;
        self.workspace_drop_preview = None;
        self.connection_drop_preview = None;
        cx.notify();
    }

    fn set_dragging_connection_id(&mut self, connection_id: i64, cx: &mut Context<Self>) {
        if self.dragging_connection_id == Some(connection_id) {
            return;
        }

        self.dragging_connection_id = Some(connection_id);
        cx.notify();
    }

    fn render_manual_drop_indicator(position: ManualInsertPosition, cx: &App) -> AnyElement {
        let edge = match position {
            ManualInsertPosition::Before => ManualDropIndicatorEdge::Top,
            ManualInsertPosition::After => ManualDropIndicatorEdge::Bottom,
        };
        Self::render_manual_drop_indicator_for_edge(edge, cx)
    }

    fn render_manual_drop_indicator_for_edge(
        edge: ManualDropIndicatorEdge,
        cx: &App,
    ) -> AnyElement {
        let indicator = div().absolute().rounded_full().bg(cx.theme().drag_border);

        match edge {
            ManualDropIndicatorEdge::Top => indicator.left_3().right_3().top_0().h(px(3.0)),
            ManualDropIndicatorEdge::Bottom => indicator.left_3().right_3().bottom_0().h(px(3.0)),
            ManualDropIndicatorEdge::Left => indicator.left_0().top_3().bottom_3().w(px(3.0)),
            ManualDropIndicatorEdge::Right => indicator.right_0().top_3().bottom_3().w(px(3.0)),
        }
        .into_any_element()
    }

    fn render_connection_card_overlay_indicator(
        &self,
        bounds: Bounds<Pixels>,
        cx: &App,
    ) -> AnyElement {
        div()
            .absolute()
            .left(bounds.origin.x)
            .top(bounds.origin.y)
            .w(bounds.size.width)
            .h(bounds.size.height)
            .rounded_lg()
            .border_2()
            .border_dashed()
            .border_color(cx.theme().drag_border)
            .bg(cx.theme().drop_target.opacity(0.16))
            .into_any_element()
    }

    fn update_workspace_drag_preview_size(&mut self, workspace_id: i64, size: DragPreviewSize) {
        self.workspace_drag_preview_sizes.insert(workspace_id, size);
    }

    fn update_connection_list_drag_preview_size(
        &mut self,
        connection_id: i64,
        size: DragPreviewSize,
    ) {
        self.connection_list_drag_preview_sizes
            .insert(connection_id, size);
    }

    fn update_connection_card_drag_preview_size(
        &mut self,
        connection_id: i64,
        size: DragPreviewSize,
    ) {
        self.connection_card_drag_preview_sizes
            .insert(connection_id, size);
    }

    fn update_connection_card_bounds(&mut self, connection_id: i64, bounds: Bounds<Pixels>) {
        self.connection_card_bounds.insert(connection_id, bounds);
    }

    fn update_connection_grid_bounds(&mut self, workspace_id: Option<i64>, bounds: Bounds<Pixels>) {
        self.connection_grid_bounds.insert(workspace_id, bounds);
    }

    fn preview_for_connection_card_gap(
        &self,
        visible_connection_ids: &[i64],
        workspace_id: Option<i64>,
        dragged_connection_id: i64,
        position: Point<Pixels>,
    ) -> Option<ConnectionDropPreview> {
        let visible_card_bounds = visible_connection_ids
            .iter()
            .filter_map(|&connection_id| {
                if connection_id == dragged_connection_id {
                    return None;
                }

                self.connection_card_bounds
                    .get(&connection_id)
                    .copied()
                    .map(|bounds| (connection_id, bounds))
            })
            .collect::<Vec<_>>();

        preview_for_connection_card_gap_from_bounds(workspace_id, position, &visible_card_bounds)
    }

    fn connection_card_overlay_preview_bounds(
        &self,
        workspace_id: Option<i64>,
        visible_connection_ids: &[i64],
    ) -> Option<Bounds<Pixels>> {
        let preview = self
            .connection_drop_preview
            .filter(|preview| preview.workspace_id == workspace_id)?;
        let grid_bounds = self.connection_grid_bounds.get(&workspace_id).copied()?;
        let card_bounds = visible_connection_ids
            .iter()
            .filter_map(|connection_id| {
                self.connection_card_bounds
                    .get(connection_id)
                    .copied()
                    .map(|bounds| (*connection_id, bounds))
            })
            .collect::<Vec<_>>();

        connection_card_overlay_preview_bounds_from_bounds(
            preview,
            visible_connection_ids,
            grid_bounds,
            &card_bounds,
        )
    }

    fn reorder_workspaces_to_end_manually(
        &mut self,
        dragged_workspace_id: i64,
        last_workspace_id: i64,
        cx: &mut Context<Self>,
    ) {
        if dragged_workspace_id == last_workspace_id {
            self.clear_manual_drop_preview(cx);
            return;
        }

        self.reorder_workspaces_manually(
            dragged_workspace_id,
            last_workspace_id,
            ManualInsertPosition::After,
            cx,
        );
    }

    fn reorder_connections_to_end_manually(
        &mut self,
        workspace_id: Option<i64>,
        dragged_connection_id: i64,
        last_connection_id: i64,
        cx: &mut Context<Self>,
    ) {
        if dragged_connection_id == last_connection_id {
            self.clear_manual_drop_preview(cx);
            return;
        }

        self.reorder_connections_manually_at(
            workspace_id,
            dragged_connection_id,
            last_connection_id,
            ManualInsertPosition::After,
            cx,
        );
    }

    fn apply_workspace_manual_order(&mut self, ordered_workspace_ids: &[i64]) {
        for (sort_order, workspace_id) in ordered_workspace_ids.iter().enumerate() {
            if let Some(workspace) = self
                .workspaces
                .iter_mut()
                .find(|workspace| workspace.id == Some(*workspace_id))
            {
                workspace.sort_order = Some(sort_order as i64);
            }
        }
    }

    fn reorder_workspaces_manually(
        &mut self,
        dragged_workspace_id: i64,
        target_workspace_id: i64,
        position: ManualInsertPosition,
        cx: &mut Context<Self>,
    ) {
        if dragged_workspace_id == target_workspace_id {
            return;
        }

        let mut ordered_workspace_ids: Vec<i64> = self
            .workspaces
            .iter()
            .filter_map(|workspace| workspace.id)
            .collect();
        ordered_workspace_ids.sort_by(|a, b| {
            let left = self
                .workspaces
                .iter()
                .find(|workspace| workspace.id == Some(*a))
                .expect("工作区 ID 已存在于当前列表");
            let right = self
                .workspaces
                .iter()
                .find(|workspace| workspace.id == Some(*b))
                .expect("工作区 ID 已存在于当前列表");
            compare_workspaces(
                left,
                right,
                ConnectionListSortField::Manual,
                ConnectionListSortOrder::Ascending,
            )
        });

        let Some(source_index) = ordered_workspace_ids
            .iter()
            .position(|workspace_id| *workspace_id == dragged_workspace_id)
        else {
            return;
        };
        let Some(target_index) = ordered_workspace_ids
            .iter()
            .position(|workspace_id| *workspace_id == target_workspace_id)
        else {
            return;
        };

        move_item_relative_to_target(
            &mut ordered_workspace_ids,
            source_index,
            target_index,
            position,
        );
        self.apply_workspace_manual_order(&ordered_workspace_ids);
        self.workspace_drop_preview = None;
        cx.notify();

        let storage = cx.global::<GlobalStorageState>().storage.clone();
        cx.spawn(async move |this, cx: &mut AsyncApp| {
            use one_core::gpui_tokio::Tokio;

            let storage_for_task = storage.clone();
            let result = Tokio::spawn_result(cx, async move {
                let repo = storage_for_task
                    .get::<WorkspaceRepository>()
                    .ok_or_else(|| anyhow::anyhow!("WorkspaceRepository not found"))?;
                repo.reorder(&ordered_workspace_ids)
            })
            .await;

            match result {
                Ok(()) => {
                    _ = this.update(cx, |this, cx| {
                        if this.current_user.is_some() && crypto::has_master_key() {
                            this.trigger_sync(cx);
                        }
                    });
                }
                Err(error) => {
                    _ = this.update(cx, |this, cx| {
                        this.load_workspaces(cx);
                        let message = t!("Home.manual_sort_save_failed", error = error.to_string())
                            .to_string();
                        this.set_sync_feedback(SyncFeedbackLevel::Error, message);
                        if let Some(feedback) = &this.sync_feedback {
                            Self::push_sync_notification(feedback, cx);
                        }
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    fn apply_connection_manual_order(
        &mut self,
        workspace_id: Option<i64>,
        ordered_connection_ids: &[i64],
    ) {
        for (sort_order, connection_id) in ordered_connection_ids.iter().enumerate() {
            if let Some(connection) = self.connections.iter_mut().find(|connection| {
                connection.id == Some(*connection_id) && connection.workspace_id == workspace_id
            }) {
                connection.sort_order = Some(sort_order as i64);
            }
        }
    }

    fn reorder_connections_manually_at(
        &mut self,
        workspace_id: Option<i64>,
        dragged_connection_id: i64,
        target_connection_id: i64,
        position: ManualInsertPosition,
        cx: &mut Context<Self>,
    ) {
        if dragged_connection_id == target_connection_id {
            return;
        }

        let mut ordered_connection_ids =
            ordered_connection_ids_for_workspace(&self.connections, workspace_id);

        let Some(source_index) = ordered_connection_ids
            .iter()
            .position(|connection_id| *connection_id == dragged_connection_id)
        else {
            return;
        };
        let Some(target_index) = ordered_connection_ids
            .iter()
            .position(|connection_id| *connection_id == target_connection_id)
        else {
            return;
        };

        move_item_relative_to_target(
            &mut ordered_connection_ids,
            source_index,
            target_index,
            position,
        );
        self.apply_connection_manual_order(workspace_id, &ordered_connection_ids);
        self.connection_drop_preview = None;
        cx.notify();

        let storage = cx.global::<GlobalStorageState>().storage.clone();
        cx.spawn(async move |this, cx: &mut AsyncApp| {
            use one_core::gpui_tokio::Tokio;

            let storage_for_task = storage.clone();
            let result = Tokio::spawn_result(cx, async move {
                let repo = storage_for_task
                    .get::<ConnectionRepository>()
                    .ok_or_else(|| anyhow::anyhow!("ConnectionRepository not found"))?;
                repo.reorder_within_workspace(workspace_id, &ordered_connection_ids)
            })
            .await;

            match result {
                Ok(()) => {
                    _ = this.update(cx, |this, cx| {
                        if this.current_user.is_some() && crypto::has_master_key() {
                            this.trigger_sync(cx);
                        }
                    });
                }
                Err(error) => {
                    _ = this.update(cx, |this, cx| {
                        this.load_connections(cx);
                        let message = t!("Home.manual_sort_save_failed", error = error.to_string())
                            .to_string();
                        this.set_sync_feedback(SyncFeedbackLevel::Error, message);
                        if let Some(feedback) = &this.sync_feedback {
                            Self::push_sync_notification(feedback, cx);
                        }
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    fn apply_connection_workspace_move_plan(
        &mut self,
        connection_id: i64,
        plan: &ConnectionWorkspaceMovePlan,
    ) {
        if let Some(connection) = self
            .connections
            .iter_mut()
            .find(|connection| connection.id == Some(connection_id))
        {
            connection.workspace_id = plan.target_workspace_id;
        }
        self.apply_connection_manual_order(plan.source_workspace_id, &plan.source_connection_ids);
        self.apply_connection_manual_order(plan.target_workspace_id, &plan.target_connection_ids);
    }

    fn move_connection_with_plan(
        &mut self,
        connection_id: i64,
        plan: ConnectionWorkspaceMovePlan,
        cx: &mut Context<Self>,
    ) {
        self.clear_manual_drop_preview(cx);
        self.apply_connection_workspace_move_plan(connection_id, &plan);
        cx.notify();

        let storage = cx.global::<GlobalStorageState>().storage.clone();
        cx.spawn(async move |this, cx: &mut AsyncApp| {
            let result = (|| -> anyhow::Result<StoredConnection> {
                let repo = storage
                    .get::<ConnectionRepository>()
                    .ok_or_else(|| anyhow::anyhow!("ConnectionRepository not found"))?;
                repo.move_across_workspaces(
                    connection_id,
                    plan.source_workspace_id,
                    plan.target_workspace_id,
                    &plan.source_connection_ids,
                    &plan.target_connection_ids,
                )?;
                repo.get(connection_id)?.ok_or_else(|| {
                    anyhow::anyhow!(
                        t!("HomeSession.connection_updated_lost", id = connection_id).to_string()
                    )
                })
            })();

            match result {
                Ok(updated_connection) => {
                    _ = this.update(cx, |this, cx| {
                        if let Some(position) = this
                            .connections
                            .iter()
                            .position(|connection| connection.id == updated_connection.id)
                        {
                            this.connections[position] = updated_connection.clone();
                        } else {
                            this.connections.push(updated_connection.clone());
                        }

                        emit_connection_event(
                            ConnectionDataEvent::ConnectionUpdated {
                                connection: updated_connection,
                            },
                            cx,
                        );
                        cx.notify();
                    });
                }
                Err(error) => {
                    _ = this.update(cx, |this, cx| {
                        this.load_connections(cx);
                        let message = t!("Home.manual_sort_save_failed", error = error.to_string())
                            .to_string();
                        this.set_sync_feedback(SyncFeedbackLevel::Error, message);
                        if let Some(feedback) = &this.sync_feedback {
                            Self::push_sync_notification(feedback, cx);
                        }
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    fn move_connection_to_workspace_at(
        &mut self,
        connection_id: i64,
        target_workspace_id: i64,
        target_connection_id: i64,
        position: ManualInsertPosition,
        cx: &mut Context<Self>,
    ) {
        let Some(plan) = plan_connection_move_to_workspace_position(
            &self.connections,
            connection_id,
            Some(target_workspace_id),
            target_connection_id,
            position,
        ) else {
            self.clear_manual_drop_preview(cx);
            return;
        };

        self.move_connection_with_plan(connection_id, plan, cx);
    }

    fn move_connection_to_workspace_end(
        &mut self,
        connection_id: i64,
        target_workspace_id: i64,
        cx: &mut Context<Self>,
    ) {
        let Some(plan) = plan_connection_move_to_workspace_end(
            &self.connections,
            connection_id,
            Some(target_workspace_id),
        ) else {
            self.clear_manual_drop_preview(cx);
            return;
        };

        self.move_connection_with_plan(connection_id, plan, cx);
    }

    fn toggle_connection_list_sort_order(&mut self, cx: &mut Context<Self>) {
        if Self::connection_list_sort_field(cx) == ConnectionListSortField::Manual {
            return;
        }
        self.update_connection_list_preferences(
            |settings| {
                settings.connection_list_sort_order = match settings.connection_list_sort_order {
                    ConnectionListSortOrder::Ascending => ConnectionListSortOrder::Descending,
                    ConnectionListSortOrder::Descending => ConnectionListSortOrder::Ascending,
                };
            },
            cx,
        );
    }

    fn render_workspace_view(
        &self,
        search_query_lower: &str,
        selected_id: Option<i64>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        const WORKSPACE_GAP_HEIGHT: f32 = 12.0;
        let manual_sort_mode = Self::is_manual_sort_mode(cx);
        let mut workspaces_with_connections: Vec<(&Workspace, Vec<&StoredConnection>)> =
            Vec::with_capacity(self.workspaces.len());
        workspaces_with_connections.extend(
            self.workspaces
                .iter()
                .filter(|ws| {
                    if self.filtered_workspace_ids.is_empty() {
                        return true;
                    }
                    match ws.id {
                        Some(id) => self.filtered_workspace_ids.contains(&id),
                        None => true,
                    }
                })
                .map(|ws| {
                    let conn_list: Vec<&StoredConnection> = self
                        .connections
                        .iter()
                        .filter(|conn| conn.workspace_id == ws.id)
                        .filter(|conn| self.match_connection(conn, search_query_lower))
                        .filter(|conn| self.match_connection_type(conn))
                        .collect();
                    let conn_list = self.sort_connections_for_display(conn_list, cx);
                    (ws, conn_list)
                }),
        );

        let sort_field = Self::connection_list_sort_field(cx);
        let sort_order = Self::connection_list_sort_order(cx);
        let mut workspaces_with_connections = workspaces_with_connections;
        workspaces_with_connections
            .sort_by(|(a, _), (b, _)| compare_workspaces(a, b, sort_field, sort_order));
        let visible_workspaces: Vec<_> = workspaces_with_connections
            .into_iter()
            .filter(|(_, connections)| !connections.is_empty())
            .collect();
        let last_visible_workspace_id = visible_workspaces
            .last()
            .and_then(|(workspace, _)| workspace.id);

        let unassigned_connections = self.sort_connections_for_display(
            self.connections
                .iter()
                .filter(|conn| conn.workspace_id.is_none())
                .filter(|conn| self.match_connection(conn, search_query_lower))
                .filter(|conn| self.match_connection_type(conn))
                .collect(),
            cx,
        );

        div()
            .id("home-content")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll_handle)
            .p_3()
            .child({
                let mut container = v_flex().gap_0().w_full();

                for (index, (workspace, connections)) in visible_workspaces.iter().enumerate() {
                    if index > 0 {
                        if manual_sort_mode {
                            let target_workspace_id =
                                workspace.id.expect("工作区排序占位目标必须存在工作区 ID");
                            let zone_active = self.workspace_drop_preview
                                == Some(WorkspaceDropPreview {
                                    target_workspace_id,
                                    position: ManualInsertPosition::Before,
                                })
                                && cx.has_active_drag();
                            container = container.child(
                                div()
                                    .w_full()
                                    .h(px(WORKSPACE_GAP_HEIGHT))
                                    .rounded_lg()
                                    .relative()
                                    .overflow_hidden()
                                    .on_drag_move(cx.listener(
                                        move |this, drag: &DragMoveEvent<DragWorkspace>, _, cx| {
                                            if !drag.bounds.contains(&drag.event.position) {
                                                return;
                                            }

                                            let drag_workspace = drag.drag(cx);
                                            if drag_workspace.workspace_id == target_workspace_id {
                                                this.clear_manual_drop_preview(cx);
                                                return;
                                            }

                                            this.update_workspace_drop_preview(
                                                target_workspace_id,
                                                ManualInsertPosition::Before,
                                                cx,
                                            );
                                        },
                                    ))
                                    .drag_over::<DragWorkspace>(move |this, drag, _, cx| {
                                        if drag.workspace_id == target_workspace_id {
                                            this
                                        } else {
                                            this.bg(cx.theme().drop_target.opacity(0.2))
                                        }
                                    })
                                    .on_drop(cx.listener(
                                        move |this, drag: &DragWorkspace, _, cx| {
                                            cx.stop_propagation();
                                            this.reorder_workspaces_manually(
                                                drag.workspace_id,
                                                target_workspace_id,
                                                ManualInsertPosition::Before,
                                                cx,
                                            );
                                        },
                                    ))
                                    .when(cx.has_active_drag() || zone_active, |this| {
                                        this.child(
                                            div()
                                                .absolute()
                                                .left_3()
                                                .right_3()
                                                .top(px((WORKSPACE_GAP_HEIGHT - 2.0) / 2.0))
                                                .h(px(2.0))
                                                .rounded_full()
                                                .bg(cx
                                                    .theme()
                                                    .drag_border
                                                    .opacity(if zone_active { 1.0 } else { 0.45 })),
                                        )
                                    }),
                            );
                        } else {
                            container = container.child(div().w_full().h(px(WORKSPACE_GAP_HEIGHT)));
                        }
                    }

                    container = container.child(self.render_workspace_section(
                        workspace,
                        connections,
                        selected_id,
                        cx,
                    ));
                }

                if manual_sort_mode {
                    if let Some(last_workspace_id) = last_visible_workspace_id {
                        let zone_active = self.workspace_drop_preview
                            == Some(WorkspaceDropPreview {
                                target_workspace_id: last_workspace_id,
                                position: ManualInsertPosition::After,
                            })
                            && cx.has_active_drag();
                        container = container.child(
                            div()
                                .w_full()
                                .min_h(px(36.0))
                                .rounded_lg()
                                .relative()
                                .overflow_hidden()
                                .on_drag_move(cx.listener(
                                    move |this, drag: &DragMoveEvent<DragWorkspace>, _, cx| {
                                        if !drag.bounds.contains(&drag.event.position) {
                                            return;
                                        }

                                        let drag_workspace = drag.drag(cx);
                                        if drag_workspace.workspace_id == last_workspace_id {
                                            this.clear_manual_drop_preview(cx);
                                            return;
                                        }

                                        this.update_workspace_drop_preview(
                                            last_workspace_id,
                                            ManualInsertPosition::After,
                                            cx,
                                        );
                                    },
                                ))
                                .drag_over::<DragWorkspace>(move |this, drag, _, cx| {
                                    if drag.workspace_id == last_workspace_id {
                                        this
                                    } else {
                                        this.bg(cx.theme().drop_target.opacity(0.25))
                                    }
                                })
                                .on_drop(cx.listener(move |this, drag: &DragWorkspace, _, cx| {
                                    cx.stop_propagation();
                                    this.reorder_workspaces_to_end_manually(
                                        drag.workspace_id,
                                        last_workspace_id,
                                        cx,
                                    );
                                }))
                                .when(cx.has_active_drag() || zone_active, |this| {
                                    this.child(
                                        div()
                                            .absolute()
                                            .left_3()
                                            .right_3()
                                            .top(px(17.0))
                                            .h(px(2.0))
                                            .rounded_full()
                                            .bg(cx.theme().drag_border.opacity(if zone_active {
                                                1.0
                                            } else {
                                                0.45
                                            })),
                                    )
                                }),
                        );
                    }
                }

                // 如果用户没有设置工作区，直接显示连接列表；否则显示未分配工作区
                if !unassigned_connections.is_empty() {
                    let has_workspaces = self.workspaces.iter().any(|ws| ws.id.is_some());
                    if has_workspaces {
                        if !manual_sort_mode && !visible_workspaces.is_empty() {
                            container = container.child(div().w_full().h(px(WORKSPACE_GAP_HEIGHT)));
                        }
                        container = container.child(self.render_unassigned_section(
                            &unassigned_connections,
                            selected_id,
                            cx,
                        ));
                    } else {
                        container = container.child(self.render_connections_collection(
                            &unassigned_connections,
                            None,
                            selected_id,
                            cx,
                        ));
                    }
                }

                container
            })
    }

    fn render_workspace_section(
        &self,
        workspace: &Workspace,
        connections: &[&StoredConnection],
        selected_id: Option<i64>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let blur_enabled = cx.theme().window_blur_enabled;
        let window_opacity = cx.theme().backdrop_opacity;
        let workspace_bg = layered_level_surface_color(
            cx.theme().list,
            blur_enabled,
            window_opacity,
            3,
            WindowsSurfaceLayer::ContentSection,
        );
        let workspace_hover_bg = layered_level_surface_color(
            cx.theme().table_hover,
            blur_enabled,
            window_opacity,
            2,
            WindowsSurfaceLayer::ContentSection,
        );
        let workspace_id = workspace.id;
        let is_collapsed = workspace_id
            .map(|id| self.collapsed_workspaces.contains(&id))
            .unwrap_or(false);
        let manual_sort_mode = Self::is_manual_sort_mode(cx);
        let view = cx.entity().clone();
        let draggable_workspace_id = workspace_id;
        let draggable_workspace_name: SharedString = workspace.name.clone().into();
        let workspace_preview_size = workspace_id.and_then(|workspace_id| {
            self.workspace_drag_preview_sizes
                .get(&workspace_id)
                .copied()
        });
        let workspace_drop_indicator = workspace_id
            .and_then(|workspace_id| {
                self.workspace_drop_preview
                    .filter(|preview| preview.target_workspace_id == workspace_id)
                    .map(|preview| preview.position)
            })
            .filter(|_| manual_sort_mode && cx.has_active_drag());
        let connection_workspace_drop_active = workspace_id
            .map(|workspace_id| {
                manual_sort_mode
                    && cx.has_active_drag()
                    && self.connection_workspace_drop_target == Some(workspace_id)
            })
            .unwrap_or(false);
        v_flex()
            .gap_0()
            .rounded_lg()
            .border_1()
            .border_color(cx.theme().table_row_border)
            .bg(workspace_bg)
            .overflow_hidden()
            .child(
                h_flex()
                    .id(ElementId::Name(SharedString::from(format!(
                        "workspace-header-{}",
                        workspace_id.unwrap_or(0)
                    ))))
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .relative()
                    .overflow_hidden()
                    .cursor_pointer()
                    .bg(cx.theme().table_head)
                    .when(manual_sort_mode && workspace_id.is_some(), |this| {
                        this.cursor_grab()
                    })
                    .rounded_t_lg()
                    .when(!is_collapsed, |this| {
                        this.border_b_1().border_color(cx.theme().table_row_border)
                    })
                    .when(is_collapsed, |this| this.rounded_b_lg())
                    .hover(|s| s.bg(workspace_hover_bg))
                    .when(connection_workspace_drop_active, |this| {
                        this.border_color(cx.theme().table_active_border)
                            .bg(cx.theme().table_active.opacity(0.28))
                    })
                    .when(
                        manual_sort_mode && draggable_workspace_id.is_some(),
                        |this| {
                            let workspace_id = draggable_workspace_id.expect("工作区 ID 应存在");
                            let workspace_name = draggable_workspace_name.clone();
                            this.on_drag(
                                DragWorkspace {
                                    workspace_id,
                                    name: workspace_name,
                                    preview_size: workspace_preview_size,
                                },
                                |drag, _, _, cx| {
                                    cx.stop_propagation();
                                    cx.new(|_| drag.clone())
                                },
                            )
                            .on_drag_move(cx.listener(
                                move |this, drag: &DragMoveEvent<DragWorkspace>, _, cx| {
                                    if !drag.bounds.contains(&drag.event.position) {
                                        return;
                                    }

                                    let drag_workspace = drag.drag(cx);
                                    if drag_workspace.workspace_id == workspace_id {
                                        this.clear_manual_drop_preview(cx);
                                        return;
                                    }

                                    let current_position = this
                                        .workspace_drop_preview
                                        .filter(|preview| {
                                            preview.target_workspace_id == workspace_id
                                        })
                                        .map(|preview| preview.position);
                                    let position =
                                        insert_position_from_drag(drag, current_position);
                                    this.update_workspace_drop_preview(workspace_id, position, cx);
                                },
                            ))
                            .drag_over::<DragWorkspace>(move |this, drag, _, cx| {
                                if drag.workspace_id == workspace_id {
                                    this
                                } else {
                                    this.border_color(cx.theme().table_active_border)
                                        .bg(cx.theme().table_active.opacity(0.35))
                                }
                            })
                            .on_drop(cx.listener(
                                move |this, drag: &DragWorkspace, _, cx| {
                                    cx.stop_propagation();
                                    let position = this
                                        .workspace_drop_preview
                                        .filter(|preview| {
                                            preview.target_workspace_id == workspace_id
                                        })
                                        .map(|preview| preview.position)
                                        .unwrap_or(ManualInsertPosition::After);
                                    this.reorder_workspaces_manually(
                                        drag.workspace_id,
                                        workspace_id,
                                        position,
                                        cx,
                                    );
                                },
                            ))
                        },
                    )
                    .when(manual_sort_mode && workspace_id.is_some(), |this| {
                        let workspace_id = workspace_id.expect("工作区 ID 应存在");
                        this.on_drag_move(cx.listener(
                            move |this, drag: &DragMoveEvent<DragConnection>, _, cx| {
                                if !drag.bounds.contains(&drag.event.position) {
                                    return;
                                }

                                let drag_connection = drag.drag(cx);
                                if !can_drop_connection_on_workspace(
                                    drag_connection.workspace_id,
                                    Some(workspace_id),
                                ) {
                                    if this.connection_workspace_drop_target == Some(workspace_id) {
                                        this.clear_manual_drop_preview(cx);
                                    }
                                    return;
                                }

                                this.update_connection_workspace_drop_target(workspace_id, cx);
                            },
                        ))
                        .drag_over::<DragConnection>(move |this, drag, _, cx| {
                            if !can_drop_connection_on_workspace(
                                drag.workspace_id,
                                Some(workspace_id),
                            ) {
                                this
                            } else {
                                this.border_color(cx.theme().table_active_border)
                                    .bg(cx.theme().table_active.opacity(0.35))
                            }
                        })
                        .on_drop(cx.listener(
                            move |this, drag: &DragConnection, _, cx| {
                                cx.stop_propagation();
                                if !can_drop_connection_on_workspace(
                                    drag.workspace_id,
                                    Some(workspace_id),
                                ) {
                                    this.clear_manual_drop_preview(cx);
                                    return;
                                }

                                this.move_connection_to_workspace_end(
                                    drag.connection_id,
                                    workspace_id,
                                    cx,
                                );
                            },
                        ))
                    })
                    .when_some(workspace_id, |this, workspace_id| {
                        let view = view.clone();
                        this.on_prepaint(move |bounds, _, cx| {
                            let size = DragPreviewSize {
                                width: f32::from(bounds.size.width),
                                height: f32::from(bounds.size.height),
                            };
                            view.update(cx, |this, _| {
                                this.update_workspace_drag_preview_size(workspace_id, size);
                            });
                        })
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(id) = workspace_id {
                            if this.collapsed_workspaces.contains(&id) {
                                this.collapsed_workspaces.remove(&id);
                            } else {
                                this.collapsed_workspaces.insert(id);
                            }
                            cx.notify();
                        }
                    }))
                    .child(
                        Icon::new(if is_collapsed {
                            IconName::ChevronRight
                        } else {
                            IconName::ChevronDown
                        })
                        .with_size(Size::Small)
                        .text_color(cx.theme().muted_foreground),
                    )
                    .child(
                        Icon::new(IconName::AppsColor)
                            .color()
                            .with_size(Size::Medium),
                    )
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(cx.theme().table_head_foreground)
                            .child(workspace.name.clone()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(
                                t!("Home.connection_count", count = connections.len()).to_string(),
                            ),
                    )
                    .child(div().flex_1())
                    .when_some(workspace_id, |this, workspace_id| {
                        this.child(
                            h_flex()
                                .gap_1()
                                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation()
                                })
                                .child(
                                    Button::new(format!("workspace-edit-{}", workspace_id))
                                        .icon(IconName::Edit)
                                        .xsmall()
                                        .ghost()
                                        .tooltip(t!("Workspace.edit"))
                                        .on_click(cx.listener(move |_this, _, window, cx| {
                                            let parent = cx.entity();
                                            show_workspace_dialog(
                                                parent,
                                                Some(workspace_id),
                                                String::new(),
                                                window,
                                                cx,
                                            );
                                        })),
                                )
                                .child(
                                    Button::new(format!("workspace-delete-{}", workspace_id))
                                        .icon(IconName::Remove)
                                        .xsmall()
                                        .ghost()
                                        .tooltip(t!("Workspace.delete"))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.delete_workspace(workspace_id, window, cx);
                                        })),
                                ),
                        )
                    })
                    .when_some(workspace_drop_indicator, |this, position| {
                        this.child(Self::render_manual_drop_indicator(position, cx))
                    }),
            )
            .when(!connections.is_empty() && !is_collapsed, |this| {
                this.child(
                    div()
                        .p_3()
                        .when(manual_sort_mode && workspace_id.is_some(), |this| {
                            let workspace_id = workspace_id.expect("工作区 ID 应存在");
                            this.on_drag_move(cx.listener(
                                move |this, drag: &DragMoveEvent<DragConnection>, _, cx| {
                                    if !drag.bounds.contains(&drag.event.position) {
                                        return;
                                    }

                                    let drag_connection = drag.drag(cx);
                                    if can_drop_connection_on_workspace(
                                        drag_connection.workspace_id,
                                        Some(workspace_id),
                                    ) && this
                                        .connection_drop_preview
                                        .map(|preview| preview.workspace_id)
                                        != Some(Some(workspace_id))
                                    {
                                        this.update_connection_workspace_drop_target(
                                            workspace_id,
                                            cx,
                                        );
                                    }
                                },
                            ))
                            .drag_over::<DragConnection>(move |this, drag, _, cx| {
                                if can_drop_connection_on_workspace(
                                    drag.workspace_id,
                                    Some(workspace_id),
                                ) {
                                    this.bg(cx.theme().drop_target.opacity(0.22))
                                } else {
                                    this
                                }
                            })
                            .on_drop(cx.listener(
                                move |this, drag: &DragConnection, _, cx| {
                                    if !can_drop_connection_on_workspace(
                                        drag.workspace_id,
                                        Some(workspace_id),
                                    ) {
                                        return;
                                    }

                                    cx.stop_propagation();
                                    if let Some(preview) =
                                        this.connection_drop_preview.filter(|preview| {
                                            preview.workspace_id == Some(workspace_id)
                                        })
                                    {
                                        this.move_connection_to_workspace_at(
                                            drag.connection_id,
                                            workspace_id,
                                            preview.target_connection_id,
                                            preview.position,
                                            cx,
                                        );
                                    } else {
                                        this.move_connection_to_workspace_end(
                                            drag.connection_id,
                                            workspace_id,
                                            cx,
                                        );
                                    }
                                },
                            ))
                        })
                        .child(self.render_connections_collection(
                            connections,
                            workspace_id,
                            selected_id,
                            cx,
                        )),
                )
            })
    }

    fn render_connections_collection(
        &self,
        connections: &[&StoredConnection],
        workspace_id: Option<i64>,
        selected_id: Option<i64>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match Self::connection_list_view_mode(cx) {
            ConnectionListViewMode::Card => self
                .render_connections_grid(connections, workspace_id, selected_id, cx)
                .into_any_element(),
            ConnectionListViewMode::List => self
                .render_connections_list(connections, workspace_id, selected_id, cx)
                .into_any_element(),
        }
    }

    fn render_connections_list(
        &self,
        connections: &[&StoredConnection],
        workspace_id: Option<i64>,
        selected_id: Option<i64>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        const CONNECTION_LIST_GAP_HEIGHT: f32 = 8.0;
        let manual_sort_mode = Self::is_manual_sort_mode(cx);
        let last_connection_id = connections.last().and_then(|connection| connection.id);
        let mut container = v_flex().w_full().gap_0();

        for (index, conn) in connections.iter().copied().enumerate() {
            if index > 0 {
                if manual_sort_mode {
                    let target_connection_id = conn.id.expect("连接排序占位目标必须存在连接 ID");
                    let zone_active = self.connection_drop_preview
                        == Some(ConnectionDropPreview {
                            workspace_id,
                            target_connection_id,
                            position: ManualInsertPosition::Before,
                            edge: ManualDropIndicatorEdge::Top,
                        })
                        && cx.has_active_drag();
                    container = container.child(
                        div()
                            .w_full()
                            .h(px(CONNECTION_LIST_GAP_HEIGHT))
                            .rounded_lg()
                            .relative()
                            .overflow_hidden()
                            .on_drag_move(cx.listener(
                                move |this, drag: &DragMoveEvent<DragConnection>, _, cx| {
                                    if !drag.bounds.contains(&drag.event.position) {
                                        return;
                                    }

                                    let drag_connection = drag.drag(cx);
                                    if drag_connection.connection_id == target_connection_id {
                                        this.clear_manual_drop_preview(cx);
                                        return;
                                    }
                                    if !can_drop_connection_on_connection_target(
                                        drag_connection.connection_id,
                                        drag_connection.workspace_id,
                                        target_connection_id,
                                        workspace_id,
                                    ) {
                                        return;
                                    }

                                    this.update_connection_drop_preview(
                                        workspace_id,
                                        target_connection_id,
                                        ManualInsertPosition::Before,
                                        ManualDropIndicatorEdge::Top,
                                        cx,
                                    );
                                },
                            ))
                            .drag_over::<DragConnection>(move |this, drag, _, cx| {
                                if !can_drop_connection_on_connection_target(
                                    drag.connection_id,
                                    drag.workspace_id,
                                    target_connection_id,
                                    workspace_id,
                                ) {
                                    this
                                } else {
                                    this.bg(cx.theme().drop_target.opacity(0.2))
                                }
                            })
                            .on_drop(cx.listener(move |this, drag: &DragConnection, _, cx| {
                                if !can_drop_connection_on_connection_target(
                                    drag.connection_id,
                                    drag.workspace_id,
                                    target_connection_id,
                                    workspace_id,
                                ) {
                                    return;
                                }
                                cx.stop_propagation();
                                if drag.workspace_id == workspace_id {
                                    this.reorder_connections_manually_at(
                                        workspace_id,
                                        drag.connection_id,
                                        target_connection_id,
                                        ManualInsertPosition::Before,
                                        cx,
                                    );
                                } else if let Some(workspace_id) = workspace_id {
                                    this.move_connection_to_workspace_at(
                                        drag.connection_id,
                                        workspace_id,
                                        target_connection_id,
                                        ManualInsertPosition::Before,
                                        cx,
                                    );
                                }
                            }))
                            .when(cx.has_active_drag() || zone_active, |this| {
                                this.child(
                                    div()
                                        .absolute()
                                        .left_3()
                                        .right_3()
                                        .top(px((CONNECTION_LIST_GAP_HEIGHT - 2.0) / 2.0))
                                        .h(px(2.0))
                                        .rounded_full()
                                        .bg(cx.theme().drag_border.opacity(if zone_active {
                                            1.0
                                        } else {
                                            0.45
                                        })),
                                )
                            }),
                    );
                } else {
                    container = container.child(div().w_full().h(px(CONNECTION_LIST_GAP_HEIGHT)));
                }
            }

            container = container.child(self.render_connection_list_item(
                conn,
                workspace_id,
                selected_id,
                cx,
            ));
        }

        let show_tail_slot = should_render_connection_grid_tail_slot(
            manual_sort_mode,
            cx.has_active_drag(),
            self.connection_drop_preview
                .map(|preview| preview.workspace_id),
            workspace_id,
        );

        if show_tail_slot {
            if let Some(last_connection_id) = last_connection_id {
                let zone_active = self.connection_drop_preview
                    == Some(ConnectionDropPreview {
                        workspace_id,
                        target_connection_id: last_connection_id,
                        position: ManualInsertPosition::After,
                        edge: ManualDropIndicatorEdge::Bottom,
                    })
                    && cx.has_active_drag();
                container = container.child(
                    div()
                        .w_full()
                        .min_h(px(28.0))
                        .rounded_lg()
                        .relative()
                        .overflow_hidden()
                        .on_drag_move(cx.listener(
                            move |this, drag: &DragMoveEvent<DragConnection>, _, cx| {
                                if !drag.bounds.contains(&drag.event.position) {
                                    return;
                                }

                                let drag_connection = drag.drag(cx);
                                if drag_connection.connection_id == last_connection_id {
                                    this.clear_manual_drop_preview(cx);
                                    return;
                                }
                                if !can_drop_connection_on_connection_target(
                                    drag_connection.connection_id,
                                    drag_connection.workspace_id,
                                    last_connection_id,
                                    workspace_id,
                                ) {
                                    return;
                                }

                                this.update_connection_drop_preview(
                                    workspace_id,
                                    last_connection_id,
                                    ManualInsertPosition::After,
                                    ManualDropIndicatorEdge::Bottom,
                                    cx,
                                );
                            },
                        ))
                        .drag_over::<DragConnection>(move |this, drag, _, cx| {
                            if !can_drop_connection_on_connection_target(
                                drag.connection_id,
                                drag.workspace_id,
                                last_connection_id,
                                workspace_id,
                            ) {
                                this
                            } else {
                                this.bg(cx.theme().drop_target.opacity(0.25))
                            }
                        })
                        .on_drop(cx.listener(move |this, drag: &DragConnection, _, cx| {
                            if !can_drop_connection_on_connection_target(
                                drag.connection_id,
                                drag.workspace_id,
                                last_connection_id,
                                workspace_id,
                            ) {
                                return;
                            }
                            cx.stop_propagation();
                            if drag.workspace_id == workspace_id {
                                this.reorder_connections_to_end_manually(
                                    workspace_id,
                                    drag.connection_id,
                                    last_connection_id,
                                    cx,
                                );
                            } else if let Some(workspace_id) = workspace_id {
                                this.move_connection_to_workspace_at(
                                    drag.connection_id,
                                    workspace_id,
                                    last_connection_id,
                                    ManualInsertPosition::After,
                                    cx,
                                );
                            }
                        }))
                        .when(cx.has_active_drag() || zone_active, |this| {
                            this.child(
                                div()
                                    .absolute()
                                    .left_3()
                                    .right_3()
                                    .top(px(13.0))
                                    .h(px(2.0))
                                    .rounded_full()
                                    .bg(cx.theme().drag_border.opacity(if zone_active {
                                        1.0
                                    } else {
                                        0.45
                                    })),
                            )
                        }),
                );
            }
        }

        container
    }

    fn render_connection_list_item(
        &self,
        conn: &StoredConnection,
        workspace_id: Option<i64>,
        selected_id: Option<i64>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let blur_enabled = cx.theme().window_blur_enabled;
        let window_opacity = cx.theme().backdrop_opacity;
        let item_bg = layered_level_surface_color(
            cx.theme().list,
            blur_enabled,
            window_opacity,
            3,
            WindowsSurfaceLayer::ContentCard,
        );
        let item_icon_bg = layered_level_surface_color(
            cx.theme().muted,
            blur_enabled,
            window_opacity,
            2,
            WindowsSurfaceLayer::ContentSection,
        );
        let entry = self.connection_render_entry(conn);
        let element_ids = &entry.element_ids;
        let conn_id = conn.id;
        let conn_type = conn.connection_type;
        let conn_name = entry.name.clone();
        let is_selected = selected_id == conn.id;
        let subtitle = connection_subtitle(&entry);
        // 类型标签随语言变化，不能进缓存
        let list_type_label = format!("({})", conn.connection_type.label());
        // 连接 ID 缺失时无法按 ID 回查，保留一份快照兜底（用 Rc 共享，避免多次深拷贝）
        let conn_snapshot: Option<Rc<StoredConnection>> = if conn_id.is_some() {
            None
        } else {
            Some(Rc::new(conn.clone()))
        };

        let is_active = conn
            .id
            .map_or(false, |id| cx.global::<ActiveConnections>().is_active(id));
        let manual_sort_mode = Self::is_manual_sort_mode(cx);
        let view = cx.entity().clone();
        let drag_connection_id = conn.id;
        let drag_workspace_id = workspace_id;
        let drag_connection_name = conn_name.clone();
        let list_preview_size = drag_connection_id.and_then(|connection_id| {
            self.connection_list_drag_preview_sizes
                .get(&connection_id)
                .copied()
        });
        let connection_drop_indicator = drag_connection_id
            .and_then(|connection_id| {
                self.connection_drop_preview
                    .filter(|preview| {
                        preview.target_connection_id == connection_id
                            && preview.workspace_id == drag_workspace_id
                    })
                    .map(|preview| preview.edge)
            })
            .filter(|_| manual_sort_mode && cx.has_active_drag());

        // 快照仅在连接缺少 ID 时有值，分别复制给各交互闭包使用
        let conn_snapshot_for_open = conn_snapshot.clone();
        let conn_snapshot_for_sftp = conn_snapshot.clone();
        let conn_snapshot_for_duplicate = conn_snapshot.clone();
        let delete_conn_name = conn_name.clone();

        h_flex()
            .justify_between()
            .items_center()
            .gap_3()
            .id(element_ids.list_item.clone())
            .w_full()
            .min_h(px(38.0))
            .px_3()
            .py_1()
            .rounded_lg()
            .bg(item_bg)
            .border_1()
            .relative()
            .overflow_hidden()
            .shadow_sm()
            .cursor_pointer()
            .when(manual_sort_mode && drag_connection_id.is_some(), |this| {
                this.cursor_grab()
            })
            .when(is_selected, |this| {
                this.border_color(cx.theme().list_active_border)
                    .shadow_lg()
                    .border_l_3()
            })
            .when(!is_selected, |this| this.border_color(cx.theme().border))
            .hover(|style| {
                style
                    .shadow_lg()
                    .border_color(cx.theme().list_active_border)
            })
            .when(manual_sort_mode && drag_connection_id.is_some(), |this| {
                let connection_id = drag_connection_id.expect("连接 ID 应存在");
                let connection_name = drag_connection_name.clone();
                let view = view.clone();
                this.on_drag(
                    DragConnection {
                        connection_id,
                        workspace_id: drag_workspace_id,
                        name: connection_name,
                        preview_size: list_preview_size,
                    },
                    move |drag, _, _, cx| {
                        _ = view.update(cx, |this, cx| {
                            this.set_dragging_connection_id(connection_id, cx);
                        });
                        cx.stop_propagation();
                        cx.new(|_| drag.clone())
                    },
                )
                .on_drag_move(cx.listener(
                    move |this, drag: &DragMoveEvent<DragConnection>, _, cx| {
                        if !drag.bounds.contains(&drag.event.position) {
                            return;
                        }

                        let drag_connection = drag.drag(cx);
                        if drag_connection.connection_id == connection_id {
                            this.clear_manual_drop_preview(cx);
                            return;
                        }
                        if !can_drop_connection_on_connection_target(
                            drag_connection.connection_id,
                            drag_connection.workspace_id,
                            connection_id,
                            drag_workspace_id,
                        ) {
                            return;
                        }

                        let current_position = this
                            .connection_drop_preview
                            .filter(|preview| {
                                preview.target_connection_id == connection_id
                                    && preview.workspace_id == drag_workspace_id
                            })
                            .map(|preview| preview.position);
                        let position = insert_position_from_drag(drag, current_position);
                        let edge = match position {
                            ManualInsertPosition::Before => ManualDropIndicatorEdge::Top,
                            ManualInsertPosition::After => ManualDropIndicatorEdge::Bottom,
                        };
                        this.update_connection_drop_preview(
                            drag_workspace_id,
                            connection_id,
                            position,
                            edge,
                            cx,
                        );
                    },
                ))
                .drag_over::<DragConnection>(move |this, drag, _, cx| {
                    if !can_drop_connection_on_connection_target(
                        drag.connection_id,
                        drag.workspace_id,
                        connection_id,
                        drag_workspace_id,
                    ) {
                        this
                    } else {
                        this.border_color(cx.theme().drag_border)
                            .bg(cx.theme().drop_target.opacity(0.35))
                    }
                })
                .on_drop(cx.listener(move |this, drag: &DragConnection, _, cx| {
                    if !can_drop_connection_on_connection_target(
                        drag.connection_id,
                        drag.workspace_id,
                        connection_id,
                        drag_workspace_id,
                    ) {
                        return;
                    }
                    cx.stop_propagation();
                    let position = this
                        .connection_drop_preview
                        .filter(|preview| {
                            preview.target_connection_id == connection_id
                                && preview.workspace_id == drag_workspace_id
                        })
                        .map(|preview| preview.position)
                        .unwrap_or(ManualInsertPosition::After);
                    if drag.workspace_id == drag_workspace_id {
                        this.reorder_connections_manually_at(
                            drag_workspace_id,
                            drag.connection_id,
                            connection_id,
                            position,
                            cx,
                        );
                    } else if let Some(workspace_id) = drag_workspace_id {
                        this.move_connection_to_workspace_at(
                            drag.connection_id,
                            workspace_id,
                            connection_id,
                            position,
                            cx,
                        );
                    }
                }))
            })
            .when_some(drag_connection_id, |this, connection_id| {
                let view = view.clone();
                this.on_prepaint(move |bounds, _, cx| {
                    let size = DragPreviewSize {
                        width: f32::from(bounds.size.width),
                        height: f32::from(bounds.size.height),
                    };
                    view.update(cx, |this, _| {
                        this.update_connection_list_drag_preview_size(connection_id, size);
                    });
                })
            })
            .when_some(connection_drop_indicator, |this, edge| {
                this.child(Self::render_manual_drop_indicator_for_edge(edge, cx))
            })
            .on_double_click(cx.listener(move |this, _, window, cx| {
                if !crypto::has_master_key() && crypto::has_repo_password_set() {
                    this.show_encryption_key_dialog(window, cx);
                    return;
                }

                let Some(conn) = this
                    .find_connection(conn_id)
                    .or_else(|| conn_snapshot_for_open.clone().map(|conn| (*conn).clone()))
                else {
                    return;
                };
                let workspace = drag_workspace_id.and_then(|id| {
                    this.workspaces
                        .iter()
                        .find(|workspace| workspace.id == Some(id))
                        .cloned()
                });
                let strategy = build_connection_open_strategy(conn, workspace);
                strategy.open(this, window, cx);
                cx.notify();
            }))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected_connection_id = conn_id;
                cx.notify();
            }))
            .child(
                h_flex()
                    .items_center()
                    .gap_3()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .size(px(32.0))
                            .rounded(Radius::Lg.px())
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(item_icon_bg)
                            .child(render_connection_icon(conn_type, entry.database_type, 20.0)),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .flex_1()
                            .min_w_0()
                            .child({
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(cx.theme().foreground)
                                    .flex_shrink()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .child(conn_name.clone())
                            })
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .flex_shrink_0()
                                    .child(list_type_label.clone()),
                            )
                            .when_some(subtitle, |this, subtitle| {
                                this.child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .whitespace_nowrap()
                                        .child(subtitle),
                                )
                            }),
                    ),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap_1()
                    .flex_shrink_0()
                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .when(conn_type == ConnectionType::SshSftp, |this| {
                        this.child(
                            Button::new(element_ids.list_sftp.clone())
                                .icon(IconName::Folder1.color())
                                .with_size(Size::Small)
                                .primary()
                                .tooltip(t!("Home.open_sftp"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    let Some(conn) = this.find_connection(conn_id).or_else(|| {
                                        conn_snapshot_for_sftp.clone().map(|conn| (*conn).clone())
                                    }) else {
                                        return;
                                    };
                                    this.open_sftp_view(conn, window, cx);
                                })),
                        )
                    })
                    .child(
                        Button::new(element_ids.list_edit.clone())
                            .icon(IconName::Edit)
                            .with_size(Size::Small)
                            .primary()
                            .tooltip(t!("Home.edit_connection"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                let Some(conn_id) = conn_id else {
                                    return;
                                };
                                let Some(conn) = this.find_connection(Some(conn_id)) else {
                                    return;
                                };
                                // 用回查到的实时名称，避免重命名后对话框显示旧名
                                let conn_name = conn.name.clone();
                                match conn.connection_type {
                                    ConnectionType::SshSftp => {
                                        this.editing_connection_id = Some(conn_id);
                                        this.show_ssh_form(window, cx);
                                    }
                                    ConnectionType::Database => {
                                        let db_type =
                                            conn.to_db_connection().ok().map(|p| p.database_type);
                                        this.confirm_edit_connection(
                                            conn_id, conn_name, db_type, window, cx,
                                        );
                                    }
                                    ConnectionType::Redis => {
                                        this.editing_connection_id = Some(conn_id);
                                        this.show_redis_form(window, cx);
                                    }
                                    ConnectionType::MongoDB => {
                                        this.editing_connection_id = Some(conn_id);
                                        this.show_mongodb_form(window, cx);
                                    }
                                    ConnectionType::PortForwarding => {
                                        this.editing_connection_id = Some(conn_id);
                                        this.show_port_forwarding_form(window, cx);
                                    }
                                    ConnectionType::Rdp => {
                                        this.editing_connection_id = Some(conn_id);
                                        this.show_remote_desktop_form(
                                            RemoteDesktopProtocol::Rdp,
                                            window,
                                            cx,
                                        );
                                    }
                                    ConnectionType::Vnc => {
                                        this.editing_connection_id = Some(conn_id);
                                        this.show_remote_desktop_form(
                                            RemoteDesktopProtocol::Vnc,
                                            window,
                                            cx,
                                        );
                                    }
                                    _ => {}
                                }
                            })),
                    )
                    .child(
                        Button::new(element_ids.list_duplicate.clone())
                            .icon(IconName::Copy)
                            .with_size(Size::Small)
                            .primary()
                            .tooltip(t!("Home.duplicate_connection"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                let Some(conn) = this.find_connection(conn_id).or_else(|| {
                                    conn_snapshot_for_duplicate
                                        .clone()
                                        .map(|conn| (*conn).clone())
                                }) else {
                                    return;
                                };
                                this.duplicate_connection_and_open_editor(&conn, window, cx);
                            })),
                    )
                    .child(
                        Button::new(element_ids.list_remove.clone())
                            .icon(IconName::Remove)
                            .with_size(Size::Small)
                            .danger()
                            .tooltip(t!("Home.delete_connection"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                let Some(conn_id) = conn_id else {
                                    return;
                                };
                                // 优先用回查到的实时名称，避免重命名后对话框显示旧名
                                let conn_name = this
                                    .find_connection(Some(conn_id))
                                    .map(|conn| conn.name)
                                    .unwrap_or_else(|| delete_conn_name.to_string());
                                this.confirm_delete_connection(conn_id, conn_name, window, cx);
                            })),
                    ),
            )
            .when(is_active, |this| {
                this.child(
                    div()
                        .absolute()
                        .top(px(5.0))
                        .left(px(5.0))
                        .w(px(8.0))
                        .h(px(8.0))
                        .rounded_full()
                        .bg(cx.theme().success)
                        .shadow_lg(),
                )
            })
            .into_any_element()
    }

    fn render_connections_grid(
        &self,
        connections: &[&StoredConnection],
        workspace_id: Option<i64>,
        selected_id: Option<i64>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let manual_sort_mode = Self::is_manual_sort_mode(cx);
        let last_connection_id = connections.last().and_then(|connection| connection.id);
        let visible_connection_ids = connections
            .iter()
            .filter_map(|connection| connection.id)
            .collect::<Vec<_>>();
        let overlay_preview_bounds = self
            .connection_card_overlay_preview_bounds(workspace_id, &visible_connection_ids)
            .filter(|_| manual_sort_mode && cx.has_active_drag());
        let view = cx.entity().clone();
        let mut container = div()
            .flex()
            .flex_wrap()
            .w_full()
            .gap_3()
            .relative()
            .on_prepaint(move |bounds, _, cx| {
                view.update(cx, |this, _| {
                    this.update_connection_grid_bounds(workspace_id, bounds);
                });
            })
            .when(manual_sort_mode, |this| {
                let visible_connection_ids = visible_connection_ids.clone();
                this.on_drag_move(cx.listener(
                    move |this, drag: &DragMoveEvent<DragConnection>, _, cx| {
                        if !drag.bounds.contains(&drag.event.position) {
                            return;
                        }

                        let drag_connection = drag.drag(cx);
                        let is_same_workspace = drag_connection.workspace_id == workspace_id;
                        let is_cross_workspace = can_drop_connection_on_workspace(
                            drag_connection.workspace_id,
                            workspace_id,
                        );
                        if !is_same_workspace && !is_cross_workspace {
                            return;
                        }

                        if let Some(preview) = this.preview_for_connection_card_gap(
                            &visible_connection_ids,
                            workspace_id,
                            drag_connection.connection_id,
                            drag.event.position,
                        ) {
                            this.update_connection_drop_preview(
                                preview.workspace_id,
                                preview.target_connection_id,
                                preview.position,
                                preview.edge,
                                cx,
                            );
                        } else if is_cross_workspace {
                            this.update_connection_workspace_drop_target(
                                workspace_id.expect("工作区 ID 应存在"),
                                cx,
                            );
                        }
                    },
                ))
                .on_drop(cx.listener(
                    move |this, drag: &DragConnection, _, cx| {
                        if can_drop_connection_on_workspace(drag.workspace_id, workspace_id) {
                            let preview = this
                                .connection_drop_preview
                                .filter(|preview| preview.workspace_id == workspace_id);
                            cx.stop_propagation();
                            if let Some(preview) = preview {
                                this.move_connection_to_workspace_at(
                                    drag.connection_id,
                                    workspace_id.expect("工作区 ID 应存在"),
                                    preview.target_connection_id,
                                    preview.position,
                                    cx,
                                );
                            } else {
                                this.move_connection_to_workspace_end(
                                    drag.connection_id,
                                    workspace_id.expect("工作区 ID 应存在"),
                                    cx,
                                );
                            }
                            return;
                        }
                        if drag.workspace_id != workspace_id {
                            return;
                        }
                        cx.stop_propagation();

                        let Some(preview) = this
                            .connection_drop_preview
                            .filter(|preview| preview.workspace_id == workspace_id)
                        else {
                            return;
                        };

                        this.reorder_connections_manually_at(
                            workspace_id,
                            drag.connection_id,
                            preview.target_connection_id,
                            preview.position,
                            cx,
                        );
                    },
                ))
            });

        for conn in connections.iter().copied() {
            let should_render_placeholder = should_render_dragging_connection_placeholder(
                manual_sort_mode,
                cx.has_active_drag(),
                self.dragging_connection_id,
                conn.id,
            );
            container = container.child(div().w(px(240.0)).flex_shrink_0().child(
                if should_render_placeholder {
                    div().w_full().h(px(60.0)).rounded_lg().into_any_element()
                } else {
                    self.render_connection_card(conn, workspace_id, selected_id, cx)
                },
            ));
        }

        if let Some(overlay_preview_bounds) = overlay_preview_bounds {
            container = container
                .child(self.render_connection_card_overlay_indicator(overlay_preview_bounds, cx));
        }

        if manual_sort_mode && cx.has_active_drag() {
            if let Some(last_connection_id) = last_connection_id {
                let zone_active = self.connection_drop_preview
                    == Some(ConnectionDropPreview {
                        workspace_id,
                        target_connection_id: last_connection_id,
                        position: ManualInsertPosition::After,
                        edge: ManualDropIndicatorEdge::Right,
                    })
                    && cx.has_active_drag();
                container = container.child(
                    div().w(px(240.0)).flex_shrink_0().child(
                        div()
                            .w_full()
                            .h(px(60.0))
                            .rounded_lg()
                            .relative()
                            .overflow_hidden()
                            .on_drag_move(cx.listener(
                                move |this, drag: &DragMoveEvent<DragConnection>, _, cx| {
                                    if !drag.bounds.contains(&drag.event.position) {
                                        return;
                                    }

                                    let drag_connection = drag.drag(cx);
                                    if drag_connection.connection_id == last_connection_id {
                                        this.clear_manual_drop_preview(cx);
                                        return;
                                    }
                                    if !can_drop_connection_on_connection_target(
                                        drag_connection.connection_id,
                                        drag_connection.workspace_id,
                                        last_connection_id,
                                        workspace_id,
                                    ) {
                                        return;
                                    }

                                    this.update_connection_drop_preview(
                                        workspace_id,
                                        last_connection_id,
                                        ManualInsertPosition::After,
                                        ManualDropIndicatorEdge::Right,
                                        cx,
                                    );
                                },
                            ))
                            .drag_over::<DragConnection>(move |this, drag, _, cx| {
                                if !can_drop_connection_on_connection_target(
                                    drag.connection_id,
                                    drag.workspace_id,
                                    last_connection_id,
                                    workspace_id,
                                ) {
                                    this
                                } else {
                                    this.border_1()
                                        .border_color(cx.theme().drag_border)
                                        .bg(cx.theme().drop_target.opacity(0.25))
                                }
                            })
                            .on_drop(cx.listener(move |this, drag: &DragConnection, _, cx| {
                                if !can_drop_connection_on_connection_target(
                                    drag.connection_id,
                                    drag.workspace_id,
                                    last_connection_id,
                                    workspace_id,
                                ) {
                                    return;
                                }
                                cx.stop_propagation();
                                if drag.workspace_id == workspace_id {
                                    this.reorder_connections_to_end_manually(
                                        workspace_id,
                                        drag.connection_id,
                                        last_connection_id,
                                        cx,
                                    );
                                } else if let Some(workspace_id) = workspace_id {
                                    this.move_connection_to_workspace_at(
                                        drag.connection_id,
                                        workspace_id,
                                        last_connection_id,
                                        ManualInsertPosition::After,
                                        cx,
                                    );
                                }
                            }))
                            .child(
                                div()
                                    .w_full()
                                    .h_full()
                                    .rounded_lg()
                                    .border_2()
                                    .border_dashed()
                                    .border_color(cx.theme().drag_border.opacity(if zone_active {
                                        1.0
                                    } else {
                                        0.45
                                    }))
                                    .bg(cx.theme().drop_target.opacity(if zone_active {
                                        0.24
                                    } else {
                                        0.12
                                    }))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(div().w(px(56.0)).h(px(6.0)).rounded_full().bg(
                                        cx.theme().drag_border.opacity(if zone_active {
                                            0.85
                                        } else {
                                            0.4
                                        }),
                                    )),
                            ),
                    ),
                );
            }
        }
        container
    }

    fn render_unassigned_section(
        &self,
        connections: &[&StoredConnection],
        selected_id: Option<i64>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(cx.theme().foreground)
                            .child(
                                t!("Home.unassigned_workspace")
                                    .to_string()
                                    .into_any_element(),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(
                                t!("Home.connection_count", count = connections.len()).to_string(),
                            ),
                    ),
            )
            .child(self.render_connections_collection(connections, None, selected_id, cx))
    }

    fn render_connection_card(
        &self,
        conn: &StoredConnection,
        workspace_id: Option<i64>,
        selected_id: Option<i64>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let blur_enabled = cx.theme().window_blur_enabled;
        let window_opacity = cx.theme().backdrop_opacity;
        let card_bg = layered_level_surface_color(
            cx.theme().list,
            blur_enabled,
            window_opacity,
            4,
            WindowsSurfaceLayer::ContentCard,
        );
        let card_overlay_bg = layered_level_surface_color(
            cx.theme().list,
            blur_enabled,
            window_opacity,
            5,
            WindowsSurfaceLayer::ContentSection,
        );
        let entry = self.connection_render_entry(conn);
        let element_ids = &entry.element_ids;
        let conn_id = conn.id;
        let conn_type = conn.connection_type;
        let conn_name = entry.name.clone();
        let is_selected = selected_id == conn.id;
        let subtitle = connection_subtitle(&entry);
        // 连接 ID 缺失时无法按 ID 回查，保留一份快照兜底（用 Rc 共享，避免多次深拷贝）
        let conn_snapshot: Option<Rc<StoredConnection>> = if conn_id.is_some() {
            None
        } else {
            Some(Rc::new(conn.clone()))
        };

        let is_active = conn
            .id
            .map_or(false, |id| cx.global::<ActiveConnections>().is_active(id));

        let manual_sort_mode = Self::is_manual_sort_mode(cx);
        let view = cx.entity().clone();
        let drag_connection_id = conn.id;
        let drag_workspace_id = workspace_id;
        let drag_connection_name = conn_name.clone();
        let card_preview_size = drag_connection_id.and_then(|connection_id| {
            self.connection_card_drag_preview_sizes
                .get(&connection_id)
                .copied()
        });
        let connection_drop_indicator = drag_connection_id
            .and_then(|connection_id| {
                self.connection_drop_preview
                    .filter(|preview| {
                        preview.target_connection_id == connection_id
                            && preview.workspace_id == drag_workspace_id
                    })
                    .map(|preview| preview.edge)
            })
            .filter(|_| {
                manual_sort_mode
                    && cx.has_active_drag()
                    && Self::connection_list_view_mode(cx) != ConnectionListViewMode::Card
            });
        let group_name = element_ids.group.clone();
        // 快照仅在连接缺少 ID 时有值，分别复制给各交互闭包使用
        let conn_snapshot_for_open = conn_snapshot.clone();
        let conn_snapshot_for_sftp = conn_snapshot.clone();
        let conn_snapshot_for_duplicate = conn_snapshot.clone();
        let delete_conn_name = conn_name.clone();
        let card = v_flex()
            .justify_center()
            .id(element_ids.card.clone())
            .w_full()
            .h(px(60.))
            .rounded(Radius::Lg.px())
            .bg(card_bg)
            .p_2()
            .border_1()
            .rounded_lg()
            .relative()
            .overflow_hidden()
            .shadow_sm()
            .group(group_name.clone())
            .when(is_selected, |this| {
                this.border_color(cx.theme().list_active_border)
                    .shadow_lg()
                    .border_l_3()
            })
            .when(!is_selected, |this| this.border_color(cx.theme().border))
            .cursor_pointer()
            .when(manual_sort_mode && drag_connection_id.is_some(), |this| {
                this.cursor_grab()
            })
            .hover(|style| {
                style
                    .shadow_lg()
                    .border_color(cx.theme().list_active_border)
            })
            .when(manual_sort_mode && drag_connection_id.is_some(), |this| {
                let connection_id = drag_connection_id.expect("连接 ID 应存在");
                let connection_name = drag_connection_name.clone();
                let view = view.clone();
                this.on_drag(
                    DragConnection {
                        connection_id,
                        workspace_id: drag_workspace_id,
                        name: connection_name,
                        preview_size: card_preview_size,
                    },
                    move |drag, _, _, cx| {
                        _ = view.update(cx, |this, cx| {
                            this.set_dragging_connection_id(connection_id, cx);
                        });
                        cx.stop_propagation();
                        cx.new(|_| drag.clone())
                    },
                )
                .on_drag_move(cx.listener(
                    move |this, drag: &DragMoveEvent<DragConnection>, _, cx| {
                        if !drag.bounds.contains(&drag.event.position) {
                            return;
                        }

                        let drag_connection = drag.drag(cx);
                        if drag_connection.connection_id == connection_id {
                            this.clear_manual_drop_preview(cx);
                            return;
                        }
                        if !can_drop_connection_on_connection_target(
                            drag_connection.connection_id,
                            drag_connection.workspace_id,
                            connection_id,
                            drag_workspace_id,
                        ) {
                            return;
                        }

                        let (position, edge) = card_insert_preview_from_drag(drag);
                        this.update_connection_drop_preview(
                            drag_workspace_id,
                            connection_id,
                            position,
                            edge,
                            cx,
                        );
                    },
                ))
                .drag_over::<DragConnection>(move |this, drag, _, _cx| {
                    if !can_drop_connection_on_connection_target(
                        drag.connection_id,
                        drag.workspace_id,
                        connection_id,
                        drag_workspace_id,
                    ) {
                        this
                    } else {
                        this
                    }
                })
                .on_drop(cx.listener(move |this, drag: &DragConnection, _, cx| {
                    if !can_drop_connection_on_connection_target(
                        drag.connection_id,
                        drag.workspace_id,
                        connection_id,
                        drag_workspace_id,
                    ) {
                        return;
                    }
                    cx.stop_propagation();
                    let position = this
                        .connection_drop_preview
                        .filter(|preview| {
                            preview.target_connection_id == connection_id
                                && preview.workspace_id == drag_workspace_id
                        })
                        .map(|preview| preview.position)
                        .unwrap_or(ManualInsertPosition::After);
                    if drag.workspace_id == drag_workspace_id {
                        this.reorder_connections_manually_at(
                            drag_workspace_id,
                            drag.connection_id,
                            connection_id,
                            position,
                            cx,
                        );
                    } else if let Some(workspace_id) = drag_workspace_id {
                        this.move_connection_to_workspace_at(
                            drag.connection_id,
                            workspace_id,
                            connection_id,
                            position,
                            cx,
                        );
                    }
                }))
            })
            .when_some(drag_connection_id, |this, connection_id| {
                let view = view.clone();
                this.on_prepaint(move |bounds, _, cx| {
                    let size = DragPreviewSize {
                        width: f32::from(bounds.size.width),
                        height: f32::from(bounds.size.height),
                    };
                    view.update(cx, |this, _| {
                        this.update_connection_card_drag_preview_size(connection_id, size);
                        this.update_connection_card_bounds(connection_id, bounds);
                    });
                })
            })
            .when_some(connection_drop_indicator, |this, edge| {
                this.child(Self::render_manual_drop_indicator_for_edge(edge, cx))
            })
            .on_double_click(cx.listener(move |this, _, w, cx| {
                let Some(conn) = this
                    .find_connection(conn_id)
                    .or_else(|| conn_snapshot_for_open.clone().map(|conn| (*conn).clone()))
                else {
                    return;
                };
                this.open_connection_from_quick(&conn, w, cx);
                cx.notify()
            }))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected_connection_id = conn_id;
                cx.notify();
            }))
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .w_full()
                    .child(
                        div()
                            .h(px(48.0))
                            .rounded(Radius::Lg.px())
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(render_connection_icon(conn_type, entry.database_type, 40.0)),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .overflow_hidden()
                            .child({
                                let name_tooltip = conn_name.clone();
                                h_flex().gap_1().overflow_hidden().child(
                                    div()
                                        .id(element_ids.name.clone())
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(cx.theme().foreground)
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .whitespace_nowrap()
                                        .flex_shrink()
                                        .min_w_0()
                                        .tooltip(move |window, cx| {
                                            Tooltip::new(name_tooltip.clone()).build(window, cx)
                                        })
                                        .child(conn_name.clone()),
                                )
                            })
                            .when_some(subtitle, |this, subtitle| {
                                let tooltip_text = subtitle.clone();
                                this.child(
                                    div()
                                        .id(element_ids.info.clone())
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .whitespace_nowrap()
                                        .max_w_full()
                                        .tooltip(move |window, cx| {
                                            Tooltip::new(tooltip_text.clone()).build(window, cx)
                                        })
                                        .child(subtitle),
                                )
                            }),
                    ),
            )
            .child(
                // hover时显示的编辑和删除按钮（放在最后渲染，确保层级高于文字内容）
                h_flex()
                    .absolute()
                    .top_0()
                    .right_0()
                    // .gap_1()
                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .group_hover(group_name.clone(), |style| style.opacity(1.0))
                    .bg(card_overlay_bg)
                    .rounded(Radius::Lg.px())
                    .border_1()
                    .border_color(cx.theme().border.opacity(0.8))
                    .shadow_sm()
                    .cursor_pointer()
                    .opacity(0.0)
                    .when(conn_type == ConnectionType::SshSftp, |this| {
                        this.child(
                            Button::new(element_ids.sftp.clone())
                                .icon(IconName::Folder1.color())
                                .with_size(Size::Small)
                                // .primary()
                                .cursor_pointer()
                                .tooltip(t!("Home.open_sftp"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    let Some(conn) = this.find_connection(conn_id).or_else(|| {
                                        conn_snapshot_for_sftp.clone().map(|conn| (*conn).clone())
                                    }) else {
                                        return;
                                    };
                                    this.open_sftp_view(conn, window, cx);
                                })),
                        )
                    })
                    .child(
                        Button::new(element_ids.edit.clone())
                            .icon(IconName::Edit)
                            .with_size(Size::Small)
                            // .primary()
                            .cursor_pointer()
                            .tooltip(t!("Home.edit_connection"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                let Some(conn_id) = conn_id else {
                                    return;
                                };
                                let Some(conn) = this.find_connection(Some(conn_id)) else {
                                    return;
                                };
                                // 用回查到的实时名称，避免重命名后对话框显示旧名
                                let conn_name = conn.name.clone();
                                match conn.connection_type {
                                    ConnectionType::SshSftp => {
                                        this.editing_connection_id = Some(conn_id);
                                        this.show_ssh_form(window, cx);
                                    }
                                    ConnectionType::Database => {
                                        let db_type =
                                            conn.to_db_connection().ok().map(|p| p.database_type);
                                        this.confirm_edit_connection(
                                            conn_id, conn_name, db_type, window, cx,
                                        );
                                    }
                                    ConnectionType::Redis => {
                                        this.editing_connection_id = Some(conn_id);
                                        this.show_redis_form(window, cx);
                                    }
                                    ConnectionType::MongoDB => {
                                        this.editing_connection_id = Some(conn_id);
                                        this.show_mongodb_form(window, cx);
                                    }
                                    ConnectionType::PortForwarding => {
                                        this.editing_connection_id = Some(conn_id);
                                        this.show_port_forwarding_form(window, cx);
                                    }
                                    ConnectionType::Rdp => {
                                        this.editing_connection_id = Some(conn_id);
                                        this.show_remote_desktop_form(
                                            RemoteDesktopProtocol::Rdp,
                                            window,
                                            cx,
                                        );
                                    }
                                    ConnectionType::Vnc => {
                                        this.editing_connection_id = Some(conn_id);
                                        this.show_remote_desktop_form(
                                            RemoteDesktopProtocol::Vnc,
                                            window,
                                            cx,
                                        );
                                    }
                                    _ => {}
                                }
                            })),
                    )
                    .child(
                        Button::new(element_ids.duplicate.clone())
                            .icon(IconName::Copy)
                            .with_size(Size::Small)
                            // .primary()
                            .cursor_pointer()
                            .tooltip(t!("Home.duplicate_connection"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                let Some(conn) = this.find_connection(conn_id).or_else(|| {
                                    conn_snapshot_for_duplicate
                                        .clone()
                                        .map(|conn| (*conn).clone())
                                }) else {
                                    return;
                                };
                                this.duplicate_connection_and_open_editor(&conn, window, cx);
                            })),
                    )
                    .child(
                        Button::new(element_ids.remove.clone())
                            .icon(IconName::Remove)
                            .with_size(Size::Small)
                            .danger()
                            .cursor_pointer()
                            .tooltip(t!("Home.delete_connection"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                let Some(conn_id) = conn_id else {
                                    return;
                                };
                                // 优先用回查到的实时名称，避免重命名后对话框显示旧名
                                let conn_name = this
                                    .find_connection(Some(conn_id))
                                    .map(|conn| conn.name)
                                    .unwrap_or_else(|| delete_conn_name.to_string());
                                this.confirm_delete_connection(conn_id, conn_name, window, cx);
                            })),
                    ),
            )
            .when(is_active, |this| {
                this.child(
                    div()
                        .absolute()
                        .top(px(2.0))
                        .left(px(2.0))
                        .w(px(16.0))
                        .h(px(16.0))
                        .rounded_full()
                        .bg(cx.theme().success)
                        .shadow_lg()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Icon::new(IconName::Check)
                                .with_size(px(14.0))
                                .text_color(gpui::white()),
                        ),
                )
            });

        card.into_any_element()
    }
}

fn compare_workspaces(
    a: &Workspace,
    b: &Workspace,
    sort_field: ConnectionListSortField,
    sort_order: ConnectionListSortOrder,
) -> Ordering {
    match (a.id, b.id) {
        (None, Some(_)) => return Ordering::Greater,
        (Some(_), None) => return Ordering::Less,
        _ => {}
    }
    let cmp = match sort_field {
        ConnectionListSortField::Manual => manual_sort_value(a.sort_order)
            .cmp(&manual_sort_value(b.sort_order))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| timestamp_value(a.updated_at).cmp(&timestamp_value(b.updated_at)))
            .then_with(|| timestamp_value(a.created_at).cmp(&timestamp_value(b.created_at)))
            .then_with(|| a.id.unwrap_or(0).cmp(&b.id.unwrap_or(0))),
        ConnectionListSortField::Name => a
            .name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| timestamp_value(a.updated_at).cmp(&timestamp_value(b.updated_at)))
            .then_with(|| timestamp_value(a.created_at).cmp(&timestamp_value(b.created_at)))
            .then_with(|| a.id.unwrap_or(0).cmp(&b.id.unwrap_or(0))),
        ConnectionListSortField::CreatedAt => timestamp_value(a.created_at)
            .cmp(&timestamp_value(b.created_at))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| timestamp_value(a.updated_at).cmp(&timestamp_value(b.updated_at)))
            .then_with(|| a.id.unwrap_or(0).cmp(&b.id.unwrap_or(0))),
        ConnectionListSortField::UpdatedAt => timestamp_value(a.updated_at)
            .cmp(&timestamp_value(b.updated_at))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| timestamp_value(a.created_at).cmp(&timestamp_value(b.created_at)))
            .then_with(|| a.id.unwrap_or(0).cmp(&b.id.unwrap_or(0))),
    };
    if sort_field == ConnectionListSortField::Manual {
        return cmp;
    }
    match sort_order {
        ConnectionListSortOrder::Ascending => cmp,
        ConnectionListSortOrder::Descending => cmp.reverse(),
    }
}

fn compare_connections(
    a: &StoredConnection,
    b: &StoredConnection,
    sort_field: ConnectionListSortField,
    sort_order: ConnectionListSortOrder,
) -> Ordering {
    let cmp = match sort_field {
        ConnectionListSortField::Manual => manual_sort_value(a.sort_order)
            .cmp(&manual_sort_value(b.sort_order))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| timestamp_value(a.updated_at).cmp(&timestamp_value(b.updated_at)))
            .then_with(|| timestamp_value(a.created_at).cmp(&timestamp_value(b.created_at)))
            .then_with(|| a.id.unwrap_or(0).cmp(&b.id.unwrap_or(0))),
        ConnectionListSortField::Name => a
            .name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| timestamp_value(a.updated_at).cmp(&timestamp_value(b.updated_at)))
            .then_with(|| timestamp_value(a.created_at).cmp(&timestamp_value(b.created_at)))
            .then_with(|| a.id.unwrap_or(0).cmp(&b.id.unwrap_or(0))),
        ConnectionListSortField::CreatedAt => timestamp_value(a.created_at)
            .cmp(&timestamp_value(b.created_at))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| timestamp_value(a.updated_at).cmp(&timestamp_value(b.updated_at)))
            .then_with(|| a.id.unwrap_or(0).cmp(&b.id.unwrap_or(0))),
        ConnectionListSortField::UpdatedAt => timestamp_value(a.updated_at)
            .cmp(&timestamp_value(b.updated_at))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| timestamp_value(a.created_at).cmp(&timestamp_value(b.created_at)))
            .then_with(|| a.id.unwrap_or(0).cmp(&b.id.unwrap_or(0))),
    };
    if sort_field == ConnectionListSortField::Manual {
        return cmp;
    }

    match sort_order {
        ConnectionListSortOrder::Ascending => cmp,
        ConnectionListSortOrder::Descending => cmp.reverse(),
    }
}

fn timestamp_value(value: Option<i64>) -> i64 {
    value.unwrap_or(0)
}

fn manual_sort_value(value: Option<i64>) -> i64 {
    value.unwrap_or(i64::MAX)
}

fn ordered_connection_ids_for_workspace(
    connections: &[StoredConnection],
    workspace_id: Option<i64>,
) -> Vec<i64> {
    let mut ordered_connection_ids: Vec<i64> = connections
        .iter()
        .filter(|connection| connection.workspace_id == workspace_id)
        .filter_map(|connection| connection.id)
        .collect();
    ordered_connection_ids.sort_by(|a, b| {
        let left = connections
            .iter()
            .find(|connection| connection.id == Some(*a))
            .expect("连接 ID 已存在于当前列表");
        let right = connections
            .iter()
            .find(|connection| connection.id == Some(*b))
            .expect("连接 ID 已存在于当前列表");
        compare_connections(
            left,
            right,
            ConnectionListSortField::Manual,
            ConnectionListSortOrder::Ascending,
        )
    });
    ordered_connection_ids
}

fn can_drop_connection_on_workspace(
    drag_workspace_id: Option<i64>,
    target_workspace_id: Option<i64>,
) -> bool {
    target_workspace_id.is_some() && drag_workspace_id != target_workspace_id
}

fn can_drop_connection_on_connection_target(
    drag_connection_id: i64,
    drag_workspace_id: Option<i64>,
    target_connection_id: i64,
    target_workspace_id: Option<i64>,
) -> bool {
    drag_connection_id != target_connection_id
        && (drag_workspace_id == target_workspace_id
            || can_drop_connection_on_workspace(drag_workspace_id, target_workspace_id))
}

fn plan_connection_move_to_workspace_position(
    connections: &[StoredConnection],
    connection_id: i64,
    target_workspace_id: Option<i64>,
    target_connection_id: i64,
    position: ManualInsertPosition,
) -> Option<ConnectionWorkspaceMovePlan> {
    let dragged_connection = connections
        .iter()
        .find(|connection| connection.id == Some(connection_id))?;
    let source_workspace_id = dragged_connection.workspace_id;
    if source_workspace_id == target_workspace_id {
        return None;
    }

    let mut source_connection_ids =
        ordered_connection_ids_for_workspace(connections, source_workspace_id);
    let source_index = source_connection_ids
        .iter()
        .position(|candidate_id| *candidate_id == connection_id)?;
    source_connection_ids.remove(source_index);

    let mut target_connection_ids =
        ordered_connection_ids_for_workspace(connections, target_workspace_id);
    let target_index = target_connection_ids
        .iter()
        .position(|candidate_id| *candidate_id == target_connection_id)?;
    let insert_index = match position {
        ManualInsertPosition::Before => target_index,
        ManualInsertPosition::After => target_index + 1,
    };
    target_connection_ids.insert(insert_index, connection_id);

    Some(ConnectionWorkspaceMovePlan {
        source_workspace_id,
        target_workspace_id,
        source_connection_ids,
        target_connection_ids,
    })
}

fn plan_connection_move_to_workspace_end(
    connections: &[StoredConnection],
    connection_id: i64,
    target_workspace_id: Option<i64>,
) -> Option<ConnectionWorkspaceMovePlan> {
    let dragged_connection = connections
        .iter()
        .find(|connection| connection.id == Some(connection_id))?;
    let source_workspace_id = dragged_connection.workspace_id;
    if source_workspace_id == target_workspace_id {
        return None;
    }

    let mut source_connection_ids =
        ordered_connection_ids_for_workspace(connections, source_workspace_id);
    let source_index = source_connection_ids
        .iter()
        .position(|candidate_id| *candidate_id == connection_id)?;
    source_connection_ids.remove(source_index);

    let mut target_connection_ids =
        ordered_connection_ids_for_workspace(connections, target_workspace_id);
    target_connection_ids.push(connection_id);

    Some(ConnectionWorkspaceMovePlan {
        source_workspace_id,
        target_workspace_id,
        source_connection_ids,
        target_connection_ids,
    })
}

fn should_render_connection_grid_tail_slot(
    manual_sort_mode: bool,
    has_active_drag: bool,
    preview_workspace_id: Option<Option<i64>>,
    workspace_id: Option<i64>,
) -> bool {
    manual_sort_mode && has_active_drag && preview_workspace_id == Some(workspace_id)
}

fn should_render_dragging_connection_placeholder(
    manual_sort_mode: bool,
    has_active_drag: bool,
    dragging_connection_id: Option<i64>,
    connection_id: Option<i64>,
) -> bool {
    manual_sort_mode
        && has_active_drag
        && dragging_connection_id.is_some()
        && dragging_connection_id == connection_id
}

fn move_item_relative_to_target<T>(
    items: &mut Vec<T>,
    source_index: usize,
    target_index: usize,
    position: ManualInsertPosition,
) {
    if source_index == target_index || source_index >= items.len() || target_index >= items.len() {
        return;
    }

    let item = items.remove(source_index);
    let mut insert_index = match position {
        ManualInsertPosition::Before => target_index,
        ManualInsertPosition::After => target_index + 1,
    };

    if source_index < target_index {
        insert_index = insert_index.saturating_sub(1);
    }

    items.insert(insert_index.min(items.len()), item);
}

fn insert_position_from_drag<T>(
    drag: &DragMoveEvent<T>,
    current_position: Option<ManualInsertPosition>,
) -> ManualInsertPosition {
    let bounds = drag.bounds;
    let position = drag.event.position;
    let upper_bound = bounds.top() + bounds.size.height * 0.45;
    let lower_bound = bounds.top() + bounds.size.height * 0.55;

    if position.y <= upper_bound {
        ManualInsertPosition::Before
    } else if position.y >= lower_bound {
        ManualInsertPosition::After
    } else {
        current_position.unwrap_or_else(|| {
            if position.y < bounds.top() + bounds.size.height * 0.5 {
                ManualInsertPosition::Before
            } else {
                ManualInsertPosition::After
            }
        })
    }
}

fn card_insert_preview_from_drag<T>(
    drag: &DragMoveEvent<T>,
) -> (ManualInsertPosition, ManualDropIndicatorEdge) {
    let bounds = drag.bounds;
    let position = drag.event.position;
    let width = f32::from(bounds.size.width).max(1.0);
    let height = f32::from(bounds.size.height).max(1.0);
    let relative_x = f32::from(position.x - bounds.left()) / width;
    let relative_y = f32::from(position.y - bounds.top()) / height;
    let horizontal_distance = (relative_x - 0.5).abs();
    let vertical_distance = (relative_y - 0.5).abs();

    if horizontal_distance >= vertical_distance {
        if relative_x < 0.5 {
            (ManualInsertPosition::Before, ManualDropIndicatorEdge::Left)
        } else {
            (ManualInsertPosition::After, ManualDropIndicatorEdge::Right)
        }
    } else if relative_y < 0.5 {
        (ManualInsertPosition::Before, ManualDropIndicatorEdge::Top)
    } else {
        (ManualInsertPosition::After, ManualDropIndicatorEdge::Bottom)
    }
}

fn card_gap_preview_from_bounds(
    bounds: Bounds<Pixels>,
    position: Point<Pixels>,
) -> (ManualInsertPosition, ManualDropIndicatorEdge, f32) {
    let left = f32::from(bounds.left());
    let right = f32::from(bounds.right());
    let top = f32::from(bounds.top());
    let bottom = f32::from(bounds.bottom());
    let x = f32::from(position.x);
    let y = f32::from(position.y);

    let horizontal_overlap = x >= left && x <= right;
    let vertical_overlap = y >= top && y <= bottom;

    if vertical_overlap {
        if x < left {
            return (
                ManualInsertPosition::Before,
                ManualDropIndicatorEdge::Left,
                left - x,
            );
        }
        if x > right {
            return (
                ManualInsertPosition::After,
                ManualDropIndicatorEdge::Right,
                x - right,
            );
        }
    }

    if horizontal_overlap {
        if y < top {
            return (
                ManualInsertPosition::Before,
                ManualDropIndicatorEdge::Top,
                top - y,
            );
        }
        if y > bottom {
            return (
                ManualInsertPosition::After,
                ManualDropIndicatorEdge::Bottom,
                y - bottom,
            );
        }
    }

    let left_distance = (x - left).abs();
    let right_distance = (x - right).abs();
    let top_distance = (y - top).abs();
    let bottom_distance = (y - bottom).abs();

    let mut best = (
        ManualInsertPosition::Before,
        ManualDropIndicatorEdge::Left,
        left_distance,
    );
    for candidate in [
        (
            ManualInsertPosition::After,
            ManualDropIndicatorEdge::Right,
            right_distance,
        ),
        (
            ManualInsertPosition::Before,
            ManualDropIndicatorEdge::Top,
            top_distance,
        ),
        (
            ManualInsertPosition::After,
            ManualDropIndicatorEdge::Bottom,
            bottom_distance,
        ),
    ] {
        if candidate.2 < best.2 {
            best = candidate;
        }
    }

    best
}

fn preview_for_connection_card_gap_from_bounds(
    workspace_id: Option<i64>,
    position: Point<Pixels>,
    card_bounds: &[(i64, Bounds<Pixels>)],
) -> Option<ConnectionDropPreview> {
    let mut best_preview: Option<(f32, ConnectionDropPreview)> = None;

    for &(connection_id, bounds) in card_bounds {
        if bounds.contains(&position) {
            return None;
        }

        let (position_kind, edge, distance) = card_gap_preview_from_bounds(bounds, position);
        let preview = ConnectionDropPreview {
            workspace_id,
            target_connection_id: connection_id,
            position: position_kind,
            edge,
        };

        match best_preview {
            Some((best_distance, _)) if distance >= best_distance => {}
            _ => best_preview = Some((distance, preview)),
        }
    }

    best_preview.map(|(_, preview)| preview)
}

fn relative_bounds_in_grid(bounds: Bounds<Pixels>, grid_bounds: Bounds<Pixels>) -> Bounds<Pixels> {
    Bounds::new(
        Point::new(
            bounds.origin.x - grid_bounds.origin.x,
            bounds.origin.y - grid_bounds.origin.y,
        ),
        bounds.size,
    )
}

fn connection_card_overlay_preview_bounds_from_bounds(
    preview: ConnectionDropPreview,
    visible_connection_ids: &[i64],
    grid_bounds: Bounds<Pixels>,
    card_bounds: &[(i64, Bounds<Pixels>)],
) -> Option<Bounds<Pixels>> {
    let find_bounds = |connection_id| {
        card_bounds
            .iter()
            .find(|(candidate_id, _)| *candidate_id == connection_id)
            .map(|(_, bounds)| *bounds)
    };

    if let Some(anchor_index) = connection_card_slot_anchor_index(preview, visible_connection_ids) {
        let anchor_bounds = find_bounds(visible_connection_ids[anchor_index])?;
        let relative_anchor_bounds = relative_bounds_in_grid(anchor_bounds, grid_bounds);
        let relative_partner_bounds = anchor_index
            .checked_sub(1)
            .and_then(|index| find_bounds(visible_connection_ids[index]))
            .map(|bounds| relative_bounds_in_grid(bounds, grid_bounds));

        Some(connection_card_slot_indicator_bounds(
            relative_anchor_bounds,
            relative_partner_bounds,
        ))
    } else {
        None
    }
}

fn connection_card_slot_anchor_index(
    preview: ConnectionDropPreview,
    visible_connection_ids: &[i64],
) -> Option<usize> {
    let target_index = visible_connection_ids
        .iter()
        .position(|connection_id| *connection_id == preview.target_connection_id)?;

    match preview.position {
        ManualInsertPosition::Before => Some(target_index),
        ManualInsertPosition::After => {
            let next_index = target_index + 1;
            (next_index < visible_connection_ids.len()).then_some(next_index)
        }
    }
}

fn connection_card_slot_indicator_bounds(
    anchor_bounds: Bounds<Pixels>,
    partner_bounds: Option<Bounds<Pixels>>,
) -> Bounds<Pixels> {
    let thickness = px(12.0);
    let inset = px(8.0);

    if let Some(partner_bounds) = partner_bounds {
        let vertical_overlap_top = anchor_bounds.top().max(partner_bounds.top()) + inset;
        let vertical_overlap_bottom = anchor_bounds.bottom().min(partner_bounds.bottom()) - inset;
        let horizontal_gap = anchor_bounds.left() - partner_bounds.right();

        if horizontal_gap > px(0.0) && vertical_overlap_bottom > vertical_overlap_top {
            let center_x = partner_bounds.right() + horizontal_gap * 0.5;
            return Bounds::new(
                Point::new(center_x - thickness * 0.5, vertical_overlap_top),
                gpui::size(thickness, vertical_overlap_bottom - vertical_overlap_top),
            );
        }

        let vertical_gap = anchor_bounds.top() - partner_bounds.bottom();
        if vertical_gap > px(0.0) {
            let horizontal_overlap_left = anchor_bounds.left().max(partner_bounds.left()) + inset;
            let horizontal_overlap_right =
                anchor_bounds.right().min(partner_bounds.right()) - inset;
            let (origin_x, width) = if horizontal_overlap_right > horizontal_overlap_left {
                (
                    horizontal_overlap_left,
                    horizontal_overlap_right - horizontal_overlap_left,
                )
            } else {
                (
                    anchor_bounds.origin.x + inset,
                    (anchor_bounds.size.width - inset * 2.0).max(px(36.0)),
                )
            };
            let center_y = partner_bounds.bottom() + vertical_gap * 0.5;
            return Bounds::new(
                Point::new(origin_x, center_y - thickness * 0.5),
                gpui::size(width, thickness),
            );
        }
    }

    connection_card_overlay_indicator_bounds(anchor_bounds, ManualDropIndicatorEdge::Left)
}

fn connection_card_overlay_indicator_bounds(
    bounds: Bounds<Pixels>,
    edge: ManualDropIndicatorEdge,
) -> Bounds<Pixels> {
    let thickness = px(12.0);
    let inset = px(8.0);
    let horizontal_width = (bounds.size.width - inset * 2.0).max(px(36.0));
    let vertical_height = (bounds.size.height - inset * 2.0).max(px(36.0));

    match edge {
        ManualDropIndicatorEdge::Left => Bounds::new(
            Point::new(bounds.origin.x - thickness * 0.5, bounds.origin.y + inset),
            gpui::size(thickness, vertical_height),
        ),
        ManualDropIndicatorEdge::Right => Bounds::new(
            Point::new(
                bounds.origin.x + bounds.size.width - thickness * 0.5,
                bounds.origin.y + inset,
            ),
            gpui::size(thickness, vertical_height),
        ),
        ManualDropIndicatorEdge::Top => Bounds::new(
            Point::new(bounds.origin.x + inset, bounds.origin.y - thickness * 0.5),
            gpui::size(horizontal_width, thickness),
        ),
        ManualDropIndicatorEdge::Bottom => Bounds::new(
            Point::new(
                bounds.origin.x + inset,
                bounds.origin.y + bounds.size.height - thickness * 0.5,
            ),
            gpui::size(horizontal_width, thickness),
        ),
    }
}

#[cfg(test)]
mod connection_list_sort_tests {
    use super::*;

    fn make_connection(
        id: i64,
        name: &str,
        created_at: i64,
        updated_at: i64,
        sort_order: i64,
    ) -> StoredConnection {
        StoredConnection {
            id: Some(id),
            name: name.to_string(),
            connection_type: ConnectionType::Database,
            params: String::new(),
            sort_order: Some(sort_order),
            workspace_id: None,
            selected_databases: None,
            remark: None,
            sync_enabled: true,
            cloud_id: None,
            last_synced_at: None,
            created_at: Some(created_at),
            updated_at: Some(updated_at),
            owner_id: None,
        }
    }

    #[test]
    fn compare_connections_sorts_by_name_ascending() {
        let mut items = vec![
            make_connection(1, "zeta", 10, 30, 2),
            make_connection(2, "alpha", 20, 10, 1),
            make_connection(3, "Beta", 30, 20, 0),
        ];

        items.sort_by(|a, b| {
            compare_connections(
                a,
                b,
                ConnectionListSortField::Name,
                ConnectionListSortOrder::Ascending,
            )
        });

        let names: Vec<_> = items.into_iter().map(|item| item.name).collect();
        assert_eq!(names, vec!["alpha", "Beta", "zeta"]);
    }

    #[test]
    fn compare_connections_sorts_by_updated_at_descending() {
        let mut items = vec![
            make_connection(1, "alpha", 10, 100, 2),
            make_connection(2, "beta", 20, 300, 1),
            make_connection(3, "gamma", 30, 200, 0),
        ];

        items.sort_by(|a, b| {
            compare_connections(
                a,
                b,
                ConnectionListSortField::UpdatedAt,
                ConnectionListSortOrder::Descending,
            )
        });

        let ids: Vec<_> = items.into_iter().map(|item| item.id.unwrap()).collect();
        assert_eq!(ids, vec![2, 3, 1]);
    }

    #[test]
    fn compare_connections_sorts_by_created_at_ascending() {
        let mut items = vec![
            make_connection(1, "alpha", 30, 100, 2),
            make_connection(2, "beta", 10, 300, 1),
            make_connection(3, "gamma", 20, 200, 0),
        ];

        items.sort_by(|a, b| {
            compare_connections(
                a,
                b,
                ConnectionListSortField::CreatedAt,
                ConnectionListSortOrder::Ascending,
            )
        });

        let ids: Vec<_> = items.into_iter().map(|item| item.id.unwrap()).collect();
        assert_eq!(ids, vec![2, 3, 1]);
    }

    #[test]
    fn compare_connections_sorts_by_manual_order() {
        let mut items = vec![
            make_connection(1, "alpha", 30, 100, 2),
            make_connection(2, "beta", 10, 300, 0),
            make_connection(3, "gamma", 20, 200, 1),
        ];

        items.sort_by(|a, b| {
            compare_connections(
                a,
                b,
                ConnectionListSortField::Manual,
                ConnectionListSortOrder::Descending,
            )
        });

        let ids: Vec<_> = items.into_iter().map(|item| item.id.unwrap()).collect();
        assert_eq!(ids, vec![2, 3, 1]);
    }

    #[test]
    fn can_drop_connection_on_workspace_rejects_same_workspace_and_empty_target() {
        assert!(!can_drop_connection_on_workspace(Some(7), Some(7)));
        assert!(can_drop_connection_on_workspace(Some(7), Some(9)));
        assert!(can_drop_connection_on_workspace(None, Some(9)));
        assert!(!can_drop_connection_on_workspace(Some(7), None));
    }

    #[test]
    fn plan_connection_move_to_workspace_position_inserts_before_target_and_compacts_source() {
        let mut source_first = make_connection(1, "source-a", 10, 10, 0);
        source_first.workspace_id = Some(7);
        let mut moving = make_connection(2, "moving", 20, 20, 1);
        moving.workspace_id = Some(7);
        let mut source_last = make_connection(3, "source-b", 30, 30, 2);
        source_last.workspace_id = Some(7);
        let mut target_first = make_connection(4, "target-a", 40, 40, 0);
        target_first.workspace_id = Some(9);
        let mut target_last = make_connection(5, "target-b", 50, 50, 1);
        target_last.workspace_id = Some(9);

        let plan = plan_connection_move_to_workspace_position(
            &[source_first, moving, source_last, target_first, target_last],
            2,
            Some(9),
            5,
            ManualInsertPosition::Before,
        )
        .expect("应生成跨工作区插入计划");

        assert_eq!(plan.source_workspace_id, Some(7));
        assert_eq!(plan.target_workspace_id, Some(9));
        assert_eq!(plan.source_connection_ids, vec![1, 3]);
        assert_eq!(plan.target_connection_ids, vec![4, 2, 5]);
    }

    #[test]
    fn plan_connection_move_to_workspace_end_appends_to_target_end() {
        let mut moving = make_connection(2, "moving", 20, 20, 0);
        moving.workspace_id = Some(7);
        let mut target_first = make_connection(4, "target-a", 40, 40, 0);
        target_first.workspace_id = Some(9);
        let mut target_last = make_connection(5, "target-b", 50, 50, 1);
        target_last.workspace_id = Some(9);

        let plan =
            plan_connection_move_to_workspace_end(&[moving, target_first, target_last], 2, Some(9))
                .expect("应生成跨工作区末尾移动计划");

        assert_eq!(plan.source_workspace_id, Some(7));
        assert_eq!(plan.target_workspace_id, Some(9));
        assert!(plan.source_connection_ids.is_empty());
        assert_eq!(plan.target_connection_ids, vec![4, 5, 2]);
    }

    #[test]
    fn should_render_connection_grid_tail_slot_only_when_workspace_preview_matches() {
        assert!(should_render_connection_grid_tail_slot(
            true,
            true,
            Some(Some(7)),
            Some(7)
        ));
        assert!(!should_render_connection_grid_tail_slot(
            true,
            true,
            Some(Some(9)),
            Some(7)
        ));
        assert!(!should_render_connection_grid_tail_slot(
            true,
            false,
            Some(Some(7)),
            Some(7)
        ));
    }

    #[test]
    fn should_render_dragging_connection_placeholder_only_for_active_dragged_item() {
        assert!(should_render_dragging_connection_placeholder(
            true,
            true,
            Some(11),
            Some(11)
        ));
        assert!(!should_render_dragging_connection_placeholder(
            true,
            true,
            Some(11),
            Some(12)
        ));
        assert!(!should_render_dragging_connection_placeholder(
            true,
            false,
            Some(11),
            Some(11)
        ));
    }

    #[test]
    fn move_item_relative_to_target_moves_before_target() {
        let mut items = vec![1, 2, 3, 4];

        move_item_relative_to_target(&mut items, 3, 1, ManualInsertPosition::Before);

        assert_eq!(items, vec![1, 4, 2, 3]);
    }

    #[test]
    fn move_item_relative_to_target_moves_after_target() {
        let mut items = vec![1, 2, 3, 4];

        move_item_relative_to_target(&mut items, 0, 2, ManualInsertPosition::After);

        assert_eq!(items, vec![2, 3, 1, 4]);
    }

    fn make_card_bounds(x: f32, y: f32) -> Bounds<Pixels> {
        Bounds::new(gpui::point(px(x), px(y)), gpui::size(px(100.0), px(80.0)))
    }

    #[test]
    fn preview_for_connection_card_gap_prefers_horizontal_gap() {
        let preview = preview_for_connection_card_gap_from_bounds(
            Some(7),
            gpui::point(px(120.0), px(40.0)),
            &[
                (11, make_card_bounds(0.0, 0.0)),
                (12, make_card_bounds(140.0, 0.0)),
            ],
        );

        assert_eq!(
            preview,
            Some(ConnectionDropPreview {
                workspace_id: Some(7),
                target_connection_id: 11,
                position: ManualInsertPosition::After,
                edge: ManualDropIndicatorEdge::Right,
            })
        );
    }

    #[test]
    fn preview_for_connection_card_gap_prefers_vertical_gap() {
        let preview = preview_for_connection_card_gap_from_bounds(
            Some(7),
            gpui::point(px(50.0), px(90.0)),
            &[
                (11, make_card_bounds(0.0, 0.0)),
                (12, make_card_bounds(0.0, 100.0)),
            ],
        );

        assert_eq!(
            preview,
            Some(ConnectionDropPreview {
                workspace_id: Some(7),
                target_connection_id: 11,
                position: ManualInsertPosition::After,
                edge: ManualDropIndicatorEdge::Bottom,
            })
        );
    }

    #[test]
    fn preview_for_connection_card_gap_returns_none_inside_card() {
        let preview = preview_for_connection_card_gap_from_bounds(
            Some(7),
            gpui::point(px(40.0), px(30.0)),
            &[
                (11, make_card_bounds(0.0, 0.0)),
                (12, make_card_bounds(140.0, 0.0)),
            ],
        );

        assert_eq!(preview, None);
    }

    #[test]
    fn connection_card_slot_anchor_index_maps_after_to_next_slot() {
        let anchor_index = connection_card_slot_anchor_index(
            ConnectionDropPreview {
                workspace_id: Some(7),
                target_connection_id: 22,
                position: ManualInsertPosition::After,
                edge: ManualDropIndicatorEdge::Right,
            },
            &[11, 22, 33],
        );

        assert_eq!(anchor_index, Some(2));
    }

    #[test]
    fn connection_card_slot_indicator_bounds_for_same_row_center_between_cards() {
        let bounds = connection_card_slot_indicator_bounds(
            make_card_bounds(140.0, 30.0),
            Some(make_card_bounds(0.0, 30.0)),
        );

        assert_eq!(bounds.origin.x, px(114.0));
        assert_eq!(bounds.origin.y, px(38.0));
        assert_eq!(bounds.size.width, px(12.0));
        assert_eq!(bounds.size.height, px(64.0));
    }

    #[test]
    fn connection_card_slot_indicator_bounds_for_next_row_centers_between_rows() {
        let bounds = connection_card_slot_indicator_bounds(
            make_card_bounds(0.0, 100.0),
            Some(make_card_bounds(240.0, 0.0)),
        );

        assert_eq!(bounds.origin.x, px(8.0));
        assert_eq!(bounds.origin.y, px(84.0));
        assert_eq!(bounds.size.width, px(84.0));
        assert_eq!(bounds.size.height, px(12.0));
    }
}

impl Focusable for HomePage {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<TabContentEvent> for HomePage {}

impl TabContent for HomePage {
    fn content_key(&self) -> &'static str {
        "Home"
    }

    fn title(&self, _cx: &App) -> SharedString {
        SharedString::from(t!("Home.title"))
    }

    fn icon(&self, _cx: &App) -> Option<Icon> {
        Some(IconName::Home.color())
    }

    fn closeable(&self, _cx: &App) -> bool {
        false
    }

    fn width_size(&self, _cx: &App) -> Option<Size> {
        Some(Size::Small)
    }

    fn status_summary(&self, _cx: &App) -> Option<SharedString> {
        let workspace_count = self.workspaces.len();
        let connection_count = self.connections.len();

        let db_count = self
            .connections
            .iter()
            .filter(|c| c.connection_type == ConnectionType::Database)
            .count();
        let ssh_sftp_count = self
            .connections
            .iter()
            .filter(|c| c.connection_type == ConnectionType::SshSftp)
            .count();
        let redis_count = self
            .connections
            .iter()
            .filter(|c| c.connection_type == ConnectionType::Redis)
            .count();
        let mongo_count = self
            .connections
            .iter()
            .filter(|c| c.connection_type == ConnectionType::MongoDB)
            .count();

        let mut breakdown = Vec::new();
        if db_count > 0 {
            breakdown.push(format!("DB:{}", db_count));
        }
        if ssh_sftp_count > 0 {
            breakdown.push(format!("SSH:{}", ssh_sftp_count));
        }
        if redis_count > 0 {
            breakdown.push(format!("Redis:{}", redis_count));
        }
        if mongo_count > 0 {
            breakdown.push(format!("Mongo:{}", mongo_count));
        }

        let base = format!(
            "{} {}，{} {}{}",
            t!("Workspace.label"),
            workspace_count,
            t!("Home.connection"),
            connection_count,
            if breakdown.is_empty() {
                String::new()
            } else {
                format!("({})", breakdown.join("/"))
            }
        );

        Some(SharedString::from(base))
    }

    fn status_summary_element(&self, cx: &App) -> Option<gpui::AnyElement> {
        let workspace_count = self.workspaces.len();
        let connection_count = self.connections.len();

        let db_count = self
            .connections
            .iter()
            .filter(|c| c.connection_type == ConnectionType::Database)
            .count();
        let ssh_sftp_count = self
            .connections
            .iter()
            .filter(|c| c.connection_type == ConnectionType::SshSftp)
            .count();
        let redis_count = self
            .connections
            .iter()
            .filter(|c| c.connection_type == ConnectionType::Redis)
            .count();
        let mongo_count = self
            .connections
            .iter()
            .filter(|c| c.connection_type == ConnectionType::MongoDB)
            .count();

        let fg = cx.theme().muted_foreground;
        let fgc = cx.theme().foreground;

        let mut parts: Vec<gpui::AnyElement> = vec![];
        parts.push(
            div()
                .text_sm()
                .text_color(fg)
                .child(format!(
                    "{} {}，{} {}(",
                    t!("Workspace.label"),
                    workspace_count,
                    t!("Home.connection"),
                    connection_count
                ))
                .into_any_element(),
        );

        if db_count > 0 {
            parts.push(
                Icon::new(IconName::Database)
                    .small()
                    .text_color(fg)
                    .into_any_element(),
            );
            parts.push(
                div()
                    .text_sm()
                    .text_color(fgc)
                    .child(db_count.to_string())
                    .into_any_element(),
            );
            if ssh_sftp_count > 0 || redis_count > 0 || mongo_count > 0 {
                parts.push(div().text_sm().text_color(fg).child("/").into_any_element());
            }
        }
        if ssh_sftp_count > 0 {
            parts.push(
                Icon::new(IconName::Terminal)
                    .small()
                    .text_color(fg)
                    .into_any_element(),
            );
            parts.push(
                div()
                    .text_sm()
                    .text_color(fgc)
                    .child(ssh_sftp_count.to_string())
                    .into_any_element(),
            );
            if redis_count > 0 || mongo_count > 0 {
                parts.push(div().text_sm().text_color(fg).child("/").into_any_element());
            }
        }
        if redis_count > 0 {
            parts.push(
                Icon::new(IconName::Redis)
                    .small()
                    .text_color(fg)
                    .into_any_element(),
            );
            parts.push(
                div()
                    .text_sm()
                    .text_color(fgc)
                    .child(redis_count.to_string())
                    .into_any_element(),
            );
            if mongo_count > 0 {
                parts.push(div().text_sm().text_color(fg).child("/").into_any_element());
            }
        }
        if mongo_count > 0 {
            parts.push(
                Icon::new(IconName::MongoDB)
                    .small()
                    .text_color(fg)
                    .into_any_element(),
            );
            parts.push(
                div()
                    .text_sm()
                    .text_color(fgc)
                    .child(mongo_count.to_string())
                    .into_any_element(),
            );
        }
        parts.push(div().text_sm().text_color(fg).child(")").into_any_element());

        Some(
            h_flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap_1()
                .children(parts)
                .into_any_element(),
        )
    }
}

impl Render for HomePage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.dragging_connection_id.is_some() && !cx.has_active_drag() {
            self.dragging_connection_id = None;
        }

        // 检测会话过期：token 刷新失败时由回调设置静态标志，在此处响应
        if crate::auth::check_and_reset_session_expired() {
            self.handle_auth_state_cleared(cx);
            // 延迟弹出登录对话框，避免在 render 中直接修改窗口
            let view = cx.entity();
            window.defer(cx, move |window, cx| {
                view.update(cx, |this, cx| {
                    this.show_login_dialog(window, cx);
                });
            });
        }

        if self.master_key_unlock_prompt_pending && self.saved_connections_locked() {
            self.master_key_unlock_prompt_pending = false;
            let view = cx.entity();
            window.defer(cx, move |window, cx| {
                view.update(cx, |this, cx| {
                    this.show_encryption_key_dialog(window, cx);
                });
            });
        }

        // 检测认证错误：登录/注册失败时显示错误提示
        if let Some(error) = self.auth_error.take() {
            let view = cx.entity();
            window.defer(cx, move |window, cx| {
                let error_msg = error.clone();
                let view_for_ok = view.clone();
                window.open_dialog(cx, move |dialog, _window, _cx| {
                    let view_clone = view_for_ok.clone();
                    dialog
                        .title(t!("Auth.auth_error_title").to_string())
                        .child(error_msg.clone().into_any_element())
                        .alert()
                        .on_ok(move |_, window, cx| {
                            // 延迟到当前错误弹窗关闭后再重新打开登录弹窗，避免关闭掉新弹窗。
                            let view_for_login = view_clone.clone();
                            window.defer(cx, move |window, cx| {
                                _ = view_for_login.update(cx, |this, cx| {
                                    this.show_login_dialog(window, cx);
                                });
                            });
                            true
                        })
                });
            });
        }

        self.maybe_prompt_connection_restore(window, cx);
        let blur_enabled = cx.theme().window_blur_enabled;
        let window_opacity = cx.theme().backdrop_opacity;
        let home_shell_bg = if cfg!(target_os = "windows")
            || cx.theme().window_blur_enabled
            || cx.theme().backdrop_opacity < 1.0
        {
            cx.theme().transparent
        } else {
            layered_level_surface_color(
                cx.theme().background,
                false,
                window_opacity,
                1,
                WindowsSurfaceLayer::ContentBase,
            )
        };
        let home_content_bg = layered_level_surface_color(
            cx.theme().muted,
            blur_enabled,
            window_opacity,
            2,
            WindowsSurfaceLayer::ContentBase,
        );

        div().size_full().track_focus(&self.focus_handle).child(
            h_flex()
                .size_full()
                .child(self.render_sidebar(window, cx))
                .child(
                    v_flex()
                        .flex_1()
                        .h_full()
                        .bg(home_shell_bg)
                        .child(self.render_toolbar(window, cx))
                        .child(
                            div()
                                .flex_1()
                                .w_full()
                                .overflow_hidden()
                                .bg(home_content_bg)
                                .child(self.render_content_area(cx)),
                        ),
                ),
        )
    }
}

/// 使用当前主密钥重新加密并保存所有连接。
fn re_encrypt_all_connections(
    storage: &one_core::storage::StorageManager,
) -> anyhow::Result<usize> {
    let conn_repo = storage
        .get::<ConnectionRepository>()
        .ok_or_else(|| anyhow::anyhow!("ConnectionRepository not found"))?;

    let connections = conn_repo.list()?;
    let mut count = 0;

    for conn in connections {
        conn_repo.update(&conn)?;
        count += 1;
    }

    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::{
        HomePage, SyncFeedbackLevel, build_connection_render_entry, connection_render_fingerprint,
    };
    use one_core::cloud_sync::SyncResult;
    use one_core::storage::{ConnectionType, DatabaseType, StoredConnection};
    use rust_i18n::t;

    fn stored_connection(
        id: i64,
        name: &str,
        connection_type: ConnectionType,
        params: &str,
    ) -> StoredConnection {
        StoredConnection {
            id: Some(id),
            name: name.to_string(),
            connection_type,
            params: params.to_string(),
            sort_order: None,
            workspace_id: None,
            selected_databases: None,
            remark: None,
            sync_enabled: true,
            cloud_id: None,
            last_synced_at: None,
            created_at: None,
            updated_at: None,
            owner_id: None,
        }
    }

    #[test]
    fn connection_render_fingerprint_随名称类型与参数变化() {
        let base = stored_connection(1, "本地库", ConnectionType::Database, "{}");
        let renamed = stored_connection(1, "远程库", ConnectionType::Database, "{}");
        let retyped = stored_connection(1, "本地库", ConnectionType::Redis, "{}");
        let reparamed = stored_connection(1, "本地库", ConnectionType::Database, "{\"port\":1}");

        let fingerprint = connection_render_fingerprint(&base);
        assert_eq!(fingerprint, connection_render_fingerprint(&base));
        assert_ne!(fingerprint, connection_render_fingerprint(&renamed));
        assert_ne!(fingerprint, connection_render_fingerprint(&retyped));
        assert_ne!(fingerprint, connection_render_fingerprint(&reparamed));
    }

    #[test]
    fn connection_render_fingerprint_区分名称与参数边界() {
        // 边界歧义回归：拼接后再哈希会让这两种组合得到相同指纹
        let split = stored_connection(1, "ab", ConnectionType::Database, "cd");
        let joined = stored_connection(1, "abcd", ConnectionType::Database, "");

        assert_ne!(
            connection_render_fingerprint(&split),
            connection_render_fingerprint(&joined)
        );
    }

    #[test]
    fn build_connection_render_entry_数据库连接生成副标题与搜索字段() {
        let conn = stored_connection(
            1,
            "生产库",
            ConnectionType::Database,
            r#"{"database_type":"PostgreSQL","host":"db.example.com","port":5432,"username":"alice","password":"secret"}"#,
        );

        let entry = build_connection_render_entry(&conn);

        assert_eq!(entry.database_type, Some(DatabaseType::PostgreSQL));
        assert_eq!(
            entry.subtitle.as_ref().map(|subtitle| subtitle.as_str()),
            Some("alice@db.example.com:5432")
        );
        assert!(
            entry
                .search_fields
                .iter()
                .any(|field| field.contains("db.example.com"))
        );
        assert!(
            entry
                .search_fields
                .iter()
                .any(|field| field.contains("alice@db.example.com:5432"))
        );
        assert!(
            entry
                .search_fields
                .iter()
                .any(|field| field.contains("生产库"))
        );
    }

    #[test]
    fn build_connection_render_entry_sqlite_连接以文件路径作为副标题() {
        let conn = stored_connection(
            2,
            "本地文件",
            ConnectionType::Database,
            r#"{"database_type":"SQLite","host":"/tmp/demo.db","port":0,"username":"","password":""}"#,
        );

        let entry = build_connection_render_entry(&conn);

        assert_eq!(entry.database_type, Some(DatabaseType::SQLite));
        assert_eq!(
            entry.subtitle.as_ref().map(|subtitle| subtitle.as_str()),
            Some("/tmp/demo.db")
        );
    }

    #[test]
    fn build_connection_render_entry_外部驱动连接不生成副标题() {
        let conn = stored_connection(
            3,
            "历史连接",
            ConnectionType::Database,
            r#"{"database_type":"DuckDB","host":"localhost","port":0,"username":"","password":""}"#,
        );

        let entry = build_connection_render_entry(&conn);

        assert_eq!(entry.database_type, Some(DatabaseType::External));
        assert!(entry.subtitle.is_none());
    }

    #[test]
    fn build_connection_render_entry_redis_连接按模式生成副标题() {
        let conn = stored_connection(
            4,
            "缓存",
            ConnectionType::Redis,
            r#"{"host":"127.0.0.1","port":6379,"db_index":2}"#,
        );

        let entry = build_connection_render_entry(&conn);

        assert_eq!(
            entry.subtitle.as_ref().map(|subtitle| subtitle.as_str()),
            Some("127.0.0.1:6379/2")
        );
        assert!(
            entry
                .search_fields
                .iter()
                .any(|field| field.contains("127.0.0.1"))
        );
    }

    #[test]
    fn build_connection_render_entry_element_ids_by_connection_id() {
        let conn = stored_connection(42, "命名", ConnectionType::Redis, "{}");

        let entry = build_connection_render_entry(&conn);

        assert_eq!(entry.element_ids.card.as_str(), "conn-card-42");
        assert_eq!(entry.element_ids.list_item.as_str(), "conn-list-item-42");
        assert_eq!(entry.element_ids.group.as_str(), "conn-card-group-42");
    }

    #[test]
    fn summarize_sync_result_returns_info_when_nothing_changed() {
        let result = SyncResult::default();

        let feedback = HomePage::summarize_sync_result(&result);

        assert_eq!(feedback.level, SyncFeedbackLevel::Info);
        assert!(!feedback.message.is_empty());
    }

    #[test]
    fn summarize_sync_result_returns_success_when_changes_applied() {
        let result = SyncResult {
            uploaded: 2,
            downloaded: 1,
            deleted: 0,
            conflicts: Vec::new(),
            errors: Vec::new(),
        };

        let feedback = HomePage::summarize_sync_result(&result);

        assert_eq!(feedback.level, SyncFeedbackLevel::Success);
        assert!(
            feedback
                .message
                .contains(&t!("HomeSync.summary_uploaded", count = 2).to_string())
        );
        assert!(
            feedback
                .message
                .contains(&t!("HomeSync.summary_downloaded", count = 1).to_string())
        );
    }

    #[test]
    fn summarize_sync_result_returns_warning_when_errors_exist() {
        let result = SyncResult {
            uploaded: 1,
            downloaded: 0,
            deleted: 0,
            conflicts: Vec::new(),
            errors: vec![t!("HomeSession.first_use_setup_master_key").to_string()],
        };

        let feedback = HomePage::summarize_sync_result(&result);

        assert_eq!(feedback.level, SyncFeedbackLevel::Warning);
        assert!(!feedback.message.is_empty());
        assert!(
            feedback
                .message
                .contains(&t!("HomeSession.first_use_setup_master_key").to_string())
        );
    }
}
