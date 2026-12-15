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

mod sync_backend;
use sync_backend::can_sync;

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

mod conflict_dialog;
mod conflict_resolution;
mod connection_actions;
mod connection_cache;
mod connection_editor;
mod connection_grid;
mod connection_list;
mod connection_order;
mod drag_preview;
mod forms;
mod forwarding;
mod loading;
mod master_key;
mod pending_deletions;
mod quick_open;
mod restore;
mod restore_item;
mod sort_preferences;
mod sync;
mod sync_feedback;
mod workspace_filter;
mod workspace_order;
mod workspace_view;
mod workspaces;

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
                if key_restored && this.can_auto_sync(cx) {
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
                        // 密钥和当前后端都就绪后自动同步
                        if this.can_auto_sync(cx) {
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
                        // 密钥和当前后端都就绪后自动同步
                        if this.can_auto_sync(cx) {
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
                        // 密钥和当前后端都就绪后自动同步
                        if this.can_auto_sync(cx) {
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
                        // 密钥和当前后端都就绪后自动同步
                        if this.can_auto_sync(cx) {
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

                    // 文件后端只等主密钥恢复，服务端还需等待登录会话。
                    let backend = one_core::cloud_sync::create_backend(
                        &AppSettings::global(cx).sync_backend_type,
                    );
                    if backend.requires_login()
                        && !this.master_key_restore_pending
                        && this.can_auto_sync(cx)
                    {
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
        let can_sync = can_sync(&AppSettings::global(cx).sync_backend_type, is_logged_in);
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
mod connection_list_sort_tests;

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
