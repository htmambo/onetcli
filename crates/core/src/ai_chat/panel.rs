//! AI Chat Panel - 数据库 AI 助手对话面板

use crate::agent::registry::AgentRegistry;
use crate::agent::{AgentContext, AgentDispatcher, AgentEvent, SessionAffinity};
use crate::cloud_sync::GlobalCloudUser;
use crate::gpui_tokio::Tokio;
use crate::llm::chat_history::ChatMessage;
use crate::llm::{
    Message, ProviderConfig, ProviderConfigRevision, Role, ToolCall,
    chat_history::{MessageRepository, SessionRepository},
    manager::GlobalProviderState,
    storage::ProviderRepository,
};
use crate::storage::{GlobalStorageState, StorageManager, traits::Repository};
use gpui::KeyBinding;
use gpui::{
    AnyElement, AnyWindowHandle, App, AppContext, AsyncApp, Context, Corner, Entity, EventEmitter,
    FocusHandle, Focusable, Hsla, InteractiveElement, IntoElement, ListAlignment, ListOffset,
    ListState as MessageListState, ParentElement, Render, SharedString, Styled, Subscription,
    Window, div, list, prelude::FluentBuilder, px,
};
use gpui_component::{
    ActiveTheme, Disableable, IconName, Sizable, Size, WindowExt as _,
    button::{Button, ButtonVariants},
    dialog::DialogButtonProps,
    h_flex,
    input::{
        HistoryAction, HistoryEscape, HistoryNext, HistoryPrev, HistorySearch, Input, InputEvent,
        InputHistory, InputState, is_at_first_line_top, is_at_last_line_bottom,
    },
    list::{List, ListState},
    popover::Popover,
    text::{CodeBlock, CodeBlockRenderOptions, CodeBlockRenderer},
    v_flex,
};
use rust_i18n::t;
use std::any::Any;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};
// 使用引擎和渲染器
use super::engine::ChatEngine;
use super::rendering::ChatMessageRenderer;
use super::services::{
    HistoryLoadState, SendPreparationState, SessionError, SessionService, completion_save_error,
    extract_session_name, repository_io,
};
use super::stream::{ChatStreamProcessor, StreamEvent};
use super::types::{ChatMessageUI, MessageVariant, ToolCallStatus};
// 使用共享组件
use super::components::{
    ModelSettings, ModelSettingsEvent, ModelSettingsPanel, ProviderItem, ProviderSelectEvent,
    ProviderSelectState, SessionData, SessionListConfig, SessionListDelegate, SessionListHost,
};

/// AI 聊天面板的自定义颜色配置
///
/// 用于在终端等需要自定义主题的场景中覆盖默认颜色
#[derive(Clone, Debug)]
pub struct AiChatColors {
    /// 主背景色
    pub background: Hsla,
    /// 主前景色（文字）
    pub foreground: Hsla,
    /// 次要背景色（卡片、列表项）
    pub muted: Hsla,
    /// 次要前景色（占位符、次要文字）
    pub muted_foreground: Hsla,
    /// 边框色
    pub border: Hsla,
    /// 强调背景色
    pub accent: Hsla,
    /// 强调前景色
    pub accent_foreground: Hsla,
}

// ============================================================================
// 代码块操作扩展机制
// ============================================================================

/// 语言匹配器 - 用于匹配代码块的语言类型
#[derive(Clone)]
pub enum LanguageMatcher {
    /// 精确匹配（不区分大小写）
    Exact(Vec<&'static str>),
    /// 前缀匹配
    Prefix(&'static str),
    /// 自定义匹配函数
    Custom(Arc<dyn Fn(&str) -> bool + Send + Sync>),
    /// 匹配所有语言（包括未指定语言的代码块）
    Any,
}

impl LanguageMatcher {
    /// 创建精确匹配器（单个语言）
    pub fn exact(lang: &'static str) -> Self {
        Self::Exact(vec![lang])
    }

    /// 创建精确匹配器（多个语言）
    pub fn exact_many(langs: Vec<&'static str>) -> Self {
        Self::Exact(langs)
    }

    /// 创建 SQL 语言匹配器
    pub fn sql() -> Self {
        Self::Exact(vec![
            "sql",
            "mysql",
            "postgresql",
            "postgres",
            "sqlite",
            "mssql",
            "oracle",
            "plsql",
        ])
    }

    /// 创建 Shell/Bash 语言匹配器
    pub fn shell() -> Self {
        Self::Exact(vec![
            "bash",
            "sh",
            "shell",
            "zsh",
            "fish",
            "powershell",
            "ps1",
            "cmd",
            "batch",
        ])
    }

    /// 创建 Python 语言匹配器
    pub fn python() -> Self {
        Self::Exact(vec!["python", "py", "python3"])
    }

    /// 创建 Rust 语言匹配器
    pub fn rust() -> Self {
        Self::Exact(vec!["rust", "rs"])
    }

    /// 创建 JavaScript/TypeScript 语言匹配器
    pub fn javascript() -> Self {
        Self::Exact(vec!["javascript", "js", "typescript", "ts", "jsx", "tsx"])
    }

    /// 检查是否匹配给定的语言
    pub fn matches(&self, lang: Option<&str>) -> bool {
        match self {
            LanguageMatcher::Exact(langs) => lang.map_or(false, |l| {
                let l_lower = l.to_lowercase();
                langs
                    .iter()
                    .any(|&expected| expected.eq_ignore_ascii_case(&l_lower))
            }),
            LanguageMatcher::Prefix(prefix) => lang.map_or(false, |l| {
                l.to_lowercase().starts_with(&prefix.to_lowercase())
            }),
            LanguageMatcher::Custom(f) => lang.map_or(false, |l| f(l)),
            LanguageMatcher::Any => true,
        }
    }
}

/// 代码块操作回调函数类型
///
/// 参数：
/// - `code`: 代码块内容
/// - `lang`: 代码块语言（可能为空）
/// - `window`: 窗口引用
/// - `cx`: 应用上下文
pub type CodeBlockActionCallback =
    Arc<dyn Fn(String, Option<String>, &mut Window, &mut App) + Send + Sync>;

/// 代码块操作定义
///
/// 用于定义一个可以在代码块上执行的操作，例如：
/// - SQL 代码发送到编辑器
/// - Shell 命令复制到终端
/// - Python 代码直接运行
#[derive(Clone)]
pub struct CodeBlockAction {
    /// 唯一标识符
    pub id: SharedString,
    /// 显示图标
    pub icon: IconName,
    /// 按钮标签（可选，如果为 None 则只显示图标）
    pub label: Option<SharedString>,
    /// 语言匹配器
    pub matcher: LanguageMatcher,
    /// 操作回调
    pub callback: CodeBlockActionCallback,
}

impl CodeBlockAction {
    /// 创建新的代码块操作
    pub fn new(id: impl Into<SharedString>) -> CodeBlockActionBuilder {
        CodeBlockActionBuilder {
            id: id.into(),
            icon: IconName::SquareTerminal,
            label: None,
            matcher: LanguageMatcher::Any,
            callback: None,
        }
    }
}

/// 代码块操作构建器
pub struct CodeBlockActionBuilder {
    id: SharedString,
    icon: IconName,
    label: Option<SharedString>,
    matcher: LanguageMatcher,
    callback: Option<CodeBlockActionCallback>,
}

impl CodeBlockActionBuilder {
    /// 设置图标
    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = icon;
        self
    }

    /// 设置标签
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// 设置语言匹配器
    pub fn matcher(mut self, matcher: LanguageMatcher) -> Self {
        self.matcher = matcher;
        self
    }

    /// 设置回调函数
    pub fn on_click<F>(mut self, f: F) -> Self
    where
        F: Fn(String, Option<String>, &mut Window, &mut App) + Send + Sync + 'static,
    {
        self.callback = Some(Arc::new(f));
        self
    }

    /// 构建代码块操作
    pub fn build(self) -> Option<CodeBlockAction> {
        self.callback.map(|callback| CodeBlockAction {
            id: self.id,
            icon: self.icon,
            label: self.label,
            matcher: self.matcher,
            callback,
        })
    }
}

/// 代码块操作注册表
///
/// 用于管理和查询已注册的代码块操作
#[derive(Clone, Default)]
pub struct CodeBlockActionRegistry {
    actions: Vec<CodeBlockAction>,
}

impl CodeBlockActionRegistry {
    /// 创建空的注册表
    pub fn new() -> Self {
        Self {
            actions: Vec::new(),
        }
    }

    /// 注册一个代码块操作
    pub fn register(&mut self, action: CodeBlockAction) {
        self.actions.push(action);
    }

    /// 获取匹配指定语言的所有操作
    pub fn get_actions_for_lang(&self, lang: Option<&str>) -> Vec<&CodeBlockAction> {
        self.actions
            .iter()
            .filter(|action| action.matcher.matches(lang))
            .collect()
    }

    /// 检查是否有注册的操作
    pub fn is_empty(&self) -> bool {
        self.actions.is_empty()
    }

    /// 获取所有操作数量
    pub fn len(&self) -> usize {
        self.actions.len()
    }
}

/// AI 聊天面板事件
#[derive(Clone, Debug)]
pub enum AiChatPanelEvent {
    Close,
    ExecuteSql {
        sql: String,
        connection_id: String,
        database: Option<String>,
        schema: Option<String>,
    },
}

/// Agent 能力注入器：构建 AgentContext 时逐个调用
type CapabilityInjector = Box<dyn Fn(&mut AgentContext) + Send + Sync>;

/// AI 聊天面板
pub struct AiChatPanel {
    focus_handle: FocusHandle,

    /// 共享业务逻辑引擎
    engine: ChatEngine,
    message_list: MessageListState,

    ai_input_state: Entity<InputState>,
    /// 上下箭头历史记录（M1-M6 公共组件）
    history: InputHistory,
    provider_select_state: ProviderSelectState,

    _subscriptions: Vec<Subscription>,
    connection_name: Option<String>,
    database: Option<String>,
    history_popover_open: bool,
    session_list: Option<Entity<ListState<SessionListDelegate<AiChatPanel>>>>,
    /// 可选的自定义颜色（用于终端等需要自定义主题的场景）
    custom_colors: Option<AiChatColors>,
    /// 模型设置面板
    settings_panel: Entity<ModelSettingsPanel>,
    is_logged_in: bool,
    /// 场景专属系统提示词，仅在发送消息时前置注入
    system_instruction: Option<String>,
    /// Agent 调度模式开关（启用后 send_message 走 AgentDispatcher）
    agent_mode: bool,
    /// Agent 能力注入器（构建 AgentContext 时逐个调用）
    capability_injectors: Vec<CapabilityInjector>,
    /// Agent 会话亲和性（跨请求保持同一路由）
    session_affinity: SessionAffinity,
    /// 自定义代码块渲染器（如终端工具卡片重建）
    code_block_renderer: Option<Arc<CodeBlockRenderer>>,
    /// 面板所在窗口句柄（异步刷新 provider 时需回到自己的窗口更新选择器）
    window_handle: AnyWindowHandle,
    history_load: HistoryLoadState,
    send_preparation: SendPreparationState,
    provider_load: HistoryLoadState,
    session_list_load: HistoryLoadState,
    history_before: Option<(i64, i64)>,
    has_older_messages: bool,
    loading_older_messages: bool,
}

impl AiChatPanel {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();

        // 创建引擎
        let global_state = cx.global::<GlobalStorageState>();
        let engine = ChatEngine::new(global_state.storage.clone());

        // Agent 模式输入框
        let agent_input_state = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("AiChat.input_placeholder").to_string())
                .auto_grow(2, 6)
                .default_value("")
        });

        // 历史记录键位：用 None predicate 让 binding depth = contexts.len()（最大），
        // 优先于 InputState 内部 up→MoveUp / down→MoveDown (Some("Input"), depth_of = stack.len()-1)。
        // keymap sort: depth_b.cmp(depth_a).then(ix_b.cmp(ix_a)) — 我们的 binding 总是胜出。
        // cx.bind_keys 是全局注册，但 listener 在 element dispatch_path 中（focus_handle 祖先链），
        // 仅当当前 focus 在本 panel 的 input 上时 listener 才接收。
        cx.bind_keys([
            KeyBinding::new("up", HistoryPrev, None),
            KeyBinding::new("down", HistoryNext, None),
            KeyBinding::new("ctrl-r", HistorySearch, None),
            KeyBinding::new("escape", HistoryEscape, None),
        ]);

        // Provider/Model 选择器（回调直接接收 &mut Self，避免重复借用）
        let provider_select_state =
            ProviderSelectState::new(window, cx, |event, this, window, cx| match event {
                ProviderSelectEvent::ProviderChanged { provider_id, .. } => {
                    this.engine.provider_id = Some(provider_id.clone());
                    this.engine.selected_model = this
                        .provider_select_state
                        .update_models_for_provider(&provider_id, window, cx);
                    cx.notify();
                }
                ProviderSelectEvent::ModelChanged { model } => {
                    this.engine.selected_model = Some(model.clone());
                    cx.notify();
                }
            });

        let mut subscriptions = Vec::new();

        // 订阅 Agent 输入事件
        subscriptions.push(cx.subscribe_in(
            &agent_input_state,
            window,
            |this, _state, event, window, cx| {
                if let InputEvent::PressEnter { secondary } = event {
                    if !secondary {
                        this.submit(window, cx);
                    }
                }
            },
        ));

        // 创建模型设置面板
        let model_settings = ModelSettings::default();
        let settings_panel =
            cx.new(|cx| ModelSettingsPanel::new(model_settings.clone(), window, cx));

        // 订阅模型设置事件
        subscriptions.push(cx.subscribe_in(
            &settings_panel,
            window,
            |this, _panel, event: &ModelSettingsEvent, _window, cx| match event {
                ModelSettingsEvent::Changed(settings) => {
                    this.engine.model_settings = settings.clone();
                    cx.notify();
                }
            },
        ));

        // 订阅供应商配置变更（设置页增删改 provider 后通知已打开的面板重新加载）
        subscriptions.push(cx.observe_global::<ProviderConfigRevision>(|this, cx| {
            this.load_providers(cx);
        }));

        let window_handle = window.window_handle();

        let mut panel = Self {
            focus_handle,
            engine,
            message_list: MessageListState::new(1, ListAlignment::Bottom, px(240.)),
            ai_input_state: agent_input_state,
            history: InputHistory::new(),
            provider_select_state,
            _subscriptions: subscriptions,
            connection_name: None,
            database: None,
            history_popover_open: false,
            session_list: None,
            custom_colors: None,
            settings_panel,
            is_logged_in: GlobalCloudUser::is_logged_in(cx),
            system_instruction: None,
            agent_mode: false,
            capability_injectors: Vec::new(),
            session_affinity: SessionAffinity::new(),
            code_block_renderer: None,
            window_handle,
            history_load: HistoryLoadState::default(),
            send_preparation: SendPreparationState::default(),
            provider_load: HistoryLoadState::default(),
            session_list_load: HistoryLoadState::default(),
            history_before: None,
            has_older_messages: false,
            loading_older_messages: false,
        };

        // 加载 providers
        panel.load_providers(cx);
        // 异步加载全局最近 50 条 user 消息喂入 history（M11 跨会话历史；与 ChatPanel 同模式）
        panel.load_global_input_history(cx);
        panel
    }

    fn load_providers(&mut self, cx: &mut Context<Self>) {
        let global_state = cx.global::<GlobalStorageState>();
        let storage_manager = global_state.storage.clone();
        let is_logged_in = GlobalCloudUser::is_logged_in(cx);
        self.is_logged_in = is_logged_in;
        // 必须回到面板自己的窗口更新选择器；激活窗口可能是设置弹窗等别的窗口
        let window_handle = self.window_handle;
        let generation = self.provider_load.begin();

        cx.spawn(async move |this, cx: &mut AsyncApp| {
            let providers = repository_io(move || {
                let repo = match storage_manager.get::<ProviderRepository>() {
                    Some(r) => r,
                    None => return Vec::new(),
                };
                let mut list = match repo.list() {
                    Ok(all) => all.into_iter().filter(|p| p.enabled).collect::<Vec<_>>(),
                    Err(_) => Vec::new(),
                };
                if is_logged_in {
                    if let Ok(onet) = repo.ensure_omnihub_provider() {
                        if !list.iter().any(|p| p.id == onet.id) {
                            list.insert(0, onet);
                        }
                    }
                } else {
                    list.retain(|p| !p.is_builtin());
                }
                list
            })
            .await;

            let _ = cx.update(|cx| {
                let _ = window_handle.update(cx, |_, window, cx| {
                    if let Some(entity) = this.upgrade() {
                        entity.update(cx, |panel, cx| {
                            if !panel.provider_load.accepts(generation) {
                                return;
                            }
                            panel.engine.provider_configs = providers.clone();
                            let items: Vec<_> =
                                providers.iter().map(ProviderItem::from_config).collect();
                            panel.provider_select_state.set_providers(items, window, cx);
                            panel.engine.provider_id =
                                panel.provider_select_state.selected_provider().cloned();
                            panel.engine.selected_model =
                                panel.provider_select_state.selected_model().cloned();
                            cx.notify();
                        });
                    }
                });
            });
        })
        .detach();
    }

    pub fn set_connection_info(
        &mut self,
        connection_name: Option<String>,
        database: Option<String>,
    ) {
        self.connection_name = connection_name;
        self.database = database;
    }

    /// 设置场景专属系统提示词
    pub fn set_system_instruction(&mut self, instruction: Option<String>, cx: &mut Context<Self>) {
        self.system_instruction = instruction.and_then(|instruction| {
            let trimmed = instruction.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        });
        cx.notify();
    }

    /// 启用或关闭 Agent 调度模式
    ///
    /// 启用后 `send_message` 改走 `AgentDispatcher::dispatch`，支持工具调用；
    /// 未启用时行为与原流式聊天路径完全一致。
    pub fn set_agent_dispatch(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.agent_mode = enabled;
        cx.notify();
    }

    /// 注册 Agent 能力值，Agent 模式构建 `AgentContext` 时自动注入
    pub fn set_capability_value<T: Any + Send + Sync + Clone>(
        &mut self,
        key: impl Into<String>,
        value: T,
    ) {
        let key = key.into();
        self.capability_injectors.push(Box::new(move |ctx| {
            ctx.set_capability(key.clone(), value.clone());
        }));
    }

    /// 设置自定义代码块渲染器（如终端工具卡片重建）
    pub fn set_code_block_renderer<F>(&mut self, renderer: F, cx: &mut Context<Self>)
    where
        F: Fn(&CodeBlock, CodeBlockRenderOptions, AnyElement, &mut Window, &mut App) -> AnyElement
            + Send
            + Sync
            + 'static,
    {
        self.code_block_renderer = Some(Arc::new(renderer));
        cx.notify();
    }

    /// 设置自定义颜色（用于终端等需要自定义主题的场景）
    pub fn set_colors(&mut self, colors: AiChatColors, cx: &mut Context<Self>) {
        self.custom_colors = Some(colors);
        cx.notify();
    }

    /// 获取背景色（自定义或默认主题）
    fn background(&self, cx: &App) -> Hsla {
        self.custom_colors
            .as_ref()
            .map(|c| c.background)
            .unwrap_or_else(|| cx.theme().background)
    }

    /// 获取前景色（自定义或默认主题）
    fn foreground(&self, cx: &App) -> Hsla {
        self.custom_colors
            .as_ref()
            .map(|c| c.foreground)
            .unwrap_or_else(|| cx.theme().foreground)
    }

    /// 获取次要背景色（自定义或默认主题）
    fn muted(&self, cx: &App) -> Hsla {
        self.custom_colors
            .as_ref()
            .map(|c| c.muted)
            .unwrap_or_else(|| cx.theme().muted)
    }

    /// 获取边框色（自定义或默认主题）
    fn border(&self, cx: &App) -> Hsla {
        self.custom_colors
            .as_ref()
            .map(|c| c.border)
            .unwrap_or_else(|| cx.theme().border)
    }

    pub fn set_provider_id(&mut self, provider_id: String, cx: &mut Context<Self>) {
        self.engine.provider_id = Some(provider_id.clone());
        if let Some(config) = self
            .engine
            .provider_configs
            .iter()
            .find(|provider| provider.id.to_string() == provider_id)
        {
            let models = ProviderSelectState::build_model_list_from_config(config);
            self.engine.selected_model =
                ProviderSelectState::resolve_default_model_from_config(config, &models);
        }
        cx.notify();
    }

    /// 注册代码块操作
    pub fn register_code_block_action(&mut self, action: CodeBlockAction, cx: &mut Context<Self>) {
        self.engine.code_block_actions.register(action);
        cx.notify();
    }

    /// 批量注册代码块操作
    pub fn register_code_block_actions(
        &mut self,
        actions: Vec<CodeBlockAction>,
        cx: &mut Context<Self>,
    ) {
        for action in actions {
            self.engine.code_block_actions.register(action);
        }
        cx.notify();
    }

    /// 获取代码块操作注册表的引用（用于外部查询）
    pub fn code_block_actions(&self) -> &CodeBlockActionRegistry {
        &self.engine.code_block_actions
    }

    /// 从外部发送消息到AI聊天
    pub fn send_external_message(&mut self, message: String, cx: &mut Context<Self>) {
        if !message.trim().is_empty() {
            self.send_message(message, cx);
        }
    }

    // 创建新会话 - 同步返回，异步保存
    pub fn start_new_session(&mut self, cx: &mut Context<Self>) {
        self.history_load.begin();
        self.engine.cancel_current_operation();
        self.engine.start_new_session();
        self.message_list.reset(1);
        self.history_before = None;
        self.has_older_messages = false;
        self.loading_older_messages = false;
        self.session_affinity.reset();
        cx.notify();
    }

    async fn prepare_send(
        storage: StorageManager,
        session_id: Option<i64>,
        provider_id: String,
        content: String,
        history_count: usize,
        agent: bool,
    ) -> Result<(i64, Vec<Message>), SessionError> {
        repository_io(move || {
            let service = SessionService::new(storage.clone());
            let sid = service.ensure_session(
                session_id,
                &provider_id,
                &extract_session_name(&content),
                None,
            )?;
            service.add_user_message(sid, content.clone())?;
            let mut history =
                Self::build_agent_history_messages(&storage, Some(sid), history_count, &content);
            if !agent {
                history.push(Message::text(Role::User, &content));
            }
            Ok((sid, history))
        })
        .await
    }

    /// 取消当前操作
    pub fn cancel_current_operation(&mut self, cx: &mut Context<Self>) {
        let preparation_pending = self.send_preparation.cancel();
        self.engine.cancel_current_operation();
        if preparation_pending {
            // A blocking write cannot be cancelled. Wait for its session id before retry.
            self.engine.is_loading = true;
        } else {
            self.history_load.begin();
        }
        cx.notify();
    }

    /// 是否可以取消
    pub fn can_cancel(&self) -> bool {
        self.engine.can_cancel()
    }

    fn update_session_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sessions_data: Vec<SessionData> = self
            .engine
            .history_sessions
            .iter()
            .map(|s| SessionData::new(s.id, s.name.clone(), s.updated_at))
            .collect();
        let panel = cx.entity();

        if let Some(session_list) = &self.session_list {
            session_list.update(cx, |state, _| {
                let delegate = state.delegate_mut();
                delegate.update_sessions(sessions_data);
            });
        } else {
            self.session_list = Some(cx.new(|cx| {
                ListState::new(
                    SessionListDelegate::new(panel, sessions_data, SessionListConfig::default()),
                    window,
                    cx,
                )
                .searchable(true)
            }));
        }
    }

    fn load_history_sessions(&mut self, cx: &mut Context<Self>) {
        let global_state = cx.global::<GlobalStorageState>();
        let storage_manager = global_state.storage.clone();

        let generation = self.session_list_load.begin();
        cx.spawn(async move |this, cx: &mut AsyncApp| {
            let sessions = repository_io(move || {
                let session_repo = match storage_manager.get::<SessionRepository>() {
                    Some(r) => r,
                    None => return Vec::new(),
                };
                match session_repo.list() {
                    Ok(s) => s,
                    Err(error) => {
                        warn!(%error, "Failed to load sessions");
                        return Vec::new();
                    }
                }
            })
            .await;

            if let Some(entity) = this.upgrade() {
                let _ = cx.update(|cx| {
                    if let Some(window_id) = cx.active_window() {
                        let _ = cx.update_window(window_id, |_, window, cx| {
                            entity.update(cx, |this, cx| {
                                if !this.session_list_load.accepts(generation) {
                                    return;
                                }
                                this.engine.history_sessions = sessions;
                                this.update_session_list(window, cx);
                                cx.notify();
                            });
                        });
                    }
                });
            }
        })
        .detach();
    }

    /// 异步加载全局最近 50 条 user 消息喂入 history（与 ChatPanel 同样模式，跨会话视图）。
    ///
    /// 之前缺失：SSH terminal 路径的 AiChatPanel 从未调用，导致用户只能在当前会话本地历史
    /// 选择，无法跨会话召回（M11 修复）。
    fn load_global_input_history(&mut self, cx: &mut Context<Self>) {
        let storage_manager = cx.global::<GlobalStorageState>().storage.clone();

        cx.spawn(async move |this, cx: &mut AsyncApp| {
            let message_repo = match storage_manager.get::<MessageRepository>() {
                Some(r) => r,
                None => {
                    tracing::warn!("load_global_input_history: MessageRepository not registered");
                    return;
                }
            };
            let contents: Vec<String> = match smol::unblock(move || {
                message_repo
                    .list_recent_user(50, None)
                    .map(|msgs| msgs.into_iter().map(|m| m.content).collect::<Vec<_>>())
            })
            .await
            {
                Ok(c) => c,
                Err(e) => {
                    tracing::warn!(error = ?e, "load_global_input_history: list_recent_user failed");
                    return;
                }
            };

            if let Some(entity) = this.upgrade() {
                let _ = cx.update(|cx| {
                    if let Some(window_id) = cx.active_window() {
                        let _ = cx.update_window(window_id, |_, _window, cx| {
                            entity.update(cx, |this, cx| {
                                this.history.extend_global(contents);
                                cx.notify();
                            });
                        });
                    }
                });
            }
        })
        .detach();
    }

    fn delete_session(&mut self, session_id: i64, cx: &mut Context<Self>) {
        let global_state = cx.global::<GlobalStorageState>();
        let storage_manager = global_state.storage.clone();

        cx.spawn(async move |this, cx: &mut AsyncApp| {
            let delete_ok = repository_io(move || {
                let session_repo = match storage_manager.get::<SessionRepository>() {
                    Some(r) => r,
                    None => return false,
                };
                let message_repo = match storage_manager.get::<MessageRepository>() {
                    Some(r) => r,
                    None => return false,
                };
                message_repo.delete_by_session(session_id).is_ok()
                    && session_repo.delete(session_id).is_ok()
            })
            .await;

            if delete_ok {
                if let Some(entity) = this.upgrade() {
                    let _ = cx.update(|cx| {
                        entity.update(cx, |this, cx| {
                            if this.engine.session_id == Some(session_id) {
                                this.start_new_session(cx);
                            }
                            this.session_list_load.begin();
                            this.engine.history_sessions.retain(|s| s.id != session_id);
                            this.load_history_sessions(cx);
                            cx.notify();
                        });
                    });
                }
            }
        })
        .detach();
    }

    fn start_rename_session(
        &mut self,
        session_id: i64,
        current_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input_state = cx.new(|cx| {
            InputState::new(window, cx)
                .multi_line(true)
                .rows(1)
                .default_value(&current_name)
                .placeholder(t!("AiChat.session_name_placeholder").to_string())
        });

        let panel_entity = cx.entity();
        let input_for_dialog = input_state.clone();

        window.open_dialog(cx, move |dialog, _window, _cx| {
            let input_for_ok = input_for_dialog.clone();
            let panel_for_ok = panel_entity.clone();

            dialog
                .title(t!("AiChat.rename_session_title").to_string())
                .w(px(360.0))
                .confirm()
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(t!("Common.save").to_string())
                        .cancel_text(t!("Common.cancel").to_string()),
                )
                .on_ok(move |_, _window, cx| {
                    let new_name = input_for_ok.read(cx).value().to_string();
                    if !new_name.trim().is_empty() {
                        panel_for_ok.update(cx, |this, cx| {
                            this.rename_session(session_id, new_name, cx);
                        });
                    }
                    true
                })
                .child(
                    v_flex()
                        .gap_2()
                        .child(
                            div()
                                .text_sm()
                                .child(t!("AiChat.rename_session_prompt").to_string()),
                        )
                        .child(Input::new(&input_for_dialog).w_full()),
                )
        });
    }

    fn rename_session(&mut self, session_id: i64, new_name: String, cx: &mut Context<Self>) {
        let global_state = cx.global::<GlobalStorageState>();
        let storage_manager = global_state.storage.clone();

        cx.spawn(async move |this, cx: &mut AsyncApp| {
            let renamed = repository_io(move || {
                let session_repo = match storage_manager.get::<SessionRepository>() {
                    Some(r) => r,
                    None => return false,
                };
                if let Ok(Some(mut session)) = session_repo.get(session_id) {
                    session.name = new_name;
                    session_repo.update(&session).is_ok()
                } else {
                    false
                }
            })
            .await;

            if renamed {
                if let Some(entity) = this.upgrade() {
                    let _ = cx.update(|cx| {
                        entity.update(cx, |this, cx| {
                            this.load_history_sessions(cx);
                        });
                    });
                }
            }
        })
        .detach();
    }

    fn load_session(&mut self, session_id: i64, cx: &mut Context<Self>) {
        self.engine.cancel_current_operation();
        self.engine.session_id = Some(session_id);
        self.engine.messages.clear();
        self.message_list.reset(1);
        self.engine.is_loading = true;
        self.history_before = None;
        self.has_older_messages = false;
        self.loading_older_messages = false;
        self.session_affinity.reset();
        self.history_popover_open = false;
        self.load_history_page(session_id, None, cx);
        cx.notify();
    }

    fn load_history_page(
        &mut self,
        session_id: i64,
        before: Option<(i64, i64)>,
        cx: &mut Context<Self>,
    ) {
        let generation = self.history_load.begin();
        let storage = cx.global::<GlobalStorageState>().storage.clone();
        self.loading_older_messages = true;
        cx.spawn(async move |this, cx: &mut AsyncApp| {
            let result = repository_io(move || {
                storage
                    .get::<MessageRepository>()
                    .ok_or_else(|| anyhow::anyhow!("Message repository unavailable"))?
                    .list_before(session_id, before, 101)
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                if !this.history_load.accepts(generation)
                    || this.engine.session_id != Some(session_id)
                {
                    return;
                }
                this.loading_older_messages = false;
                if before.is_none() {
                    this.engine.is_loading = false;
                }
                match result {
                    Ok(mut messages) => {
                        this.has_older_messages = messages.len() > 100;
                        if this.has_older_messages {
                            messages.remove(0);
                        }
                        this.history_before = messages.first().map(|m| (m.created_at, m.id));
                        let mut page = ChatEngine::messages_from_history(&messages);
                        if before.is_some() {
                            this.sync_message_list_count();
                            prepend_history_page(
                                &this.message_list,
                                &mut page,
                                &mut this.engine.messages,
                            );
                        }
                        this.engine.messages = page;
                    }
                    Err(error) => {
                        warn!(%error, "Failed to load chat history");
                        this.engine.push_assistant(error.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn load_older_messages(&mut self, cx: &mut Context<Self>) {
        if self.loading_older_messages || self.engine.is_loading || !self.has_older_messages {
            return;
        }
        if let (Some(sid), Some(before)) = (self.engine.session_id, self.history_before) {
            self.load_history_page(sid, Some(before), cx);
        }
    }

    fn send_message(&mut self, content: String, cx: &mut Context<Self>) {
        if content.trim().is_empty() || self.engine.is_loading || self.send_preparation.is_pending()
        {
            return;
        }
        // 浏览中清空后禁止提交（按用户澄清 B）
        if !self.history.can_submit_in_browse(&content) {
            return;
        }

        // Agent 调度模式：走 AgentDispatcher 路由（支持工具调用）
        if self.agent_mode {
            self.send_via_agent(content, cx);
            return;
        }

        let Some(provider_id_str) = self.engine.provider_id.clone() else {
            self.engine
                .push_assistant(t!("AiChat.select_provider_first").to_string());
            cx.notify();
            return;
        };

        let provider_id: i64 = match provider_id_str.parse() {
            Ok(id) => id,
            Err(_) => {
                self.engine
                    .push_assistant(t!("AiChat.invalid_provider_id").to_string());
                cx.notify();
                return;
            }
        };

        if !self.send_preparation.begin() {
            return;
        }
        let operation_generation = self.history_load.begin();
        self.loading_older_messages = false;

        let global_provider_state = cx.global::<GlobalProviderState>().clone();
        let global_state = cx.global::<GlobalStorageState>();
        let storage_manager = global_state.storage.clone();
        let session_id = self.engine.session_id;
        let history_count = self.engine.model_settings.history_count;
        let max_tokens = self.engine.model_settings.max_tokens;
        let temperature = self.engine.model_settings.temperature;
        let system_instruction = self.system_instruction.clone();

        // 获取用户选择的模型
        let selected_model = self.engine.selected_model.clone().unwrap_or_else(|| {
            self.engine
                .provider_configs
                .iter()
                .find(|c| c.id == provider_id)
                .map(|c| c.model.clone())
                .unwrap_or_default()
        });

        // 添加用户消息到 UI 并创建助手消息占位符
        self.engine.push_user_message(content.clone());
        let assistant_msg_id = self.engine.push_streaming_assistant();

        self.engine.is_loading = true;

        // 创建取消令牌
        let cancel_token = CancellationToken::new();
        self.engine.cancel_token = Some(cancel_token.clone());

        self.scroll_messages_to_bottom();
        cx.notify();

        // ChatStreamProcessor::start 内部用 tokio::spawn 把流式请求派到
        // tokio worker 线程（worker 自带 reactor 上下文），无需主线程 enter()。

        cx.spawn(async move |this, cx: &mut AsyncApp| {
            let prepared = Self::prepare_send(
                storage_manager.clone(),
                session_id,
                provider_id_str,
                content,
                history_count,
                false,
            )
            .await;
            let cancelled = this
                .update(cx, |this, _| this.send_preparation.finish())
                .unwrap_or(true);
            let (sid, mut messages) = match prepared {
                Ok(value) => value,
                Err(error) => {
                    let _ = this.update(cx, |this, cx| {
                        if !this.history_load.accepts(operation_generation) {
                            return;
                        }
                        if !cancelled {
                            this.engine
                                .set_message_error(&assistant_msg_id, error.to_string());
                        }
                        this.engine.is_loading = false;
                        this.engine.cancel_token = None;
                        cx.notify();
                    });
                    return;
                }
            };
            let session_id = Some(sid);
            let active = this
                .update(cx, |this, cx| {
                    if !this.history_load.accepts(operation_generation) {
                        return false;
                    }
                    this.engine.session_id = session_id;
                    this.load_history_sessions(cx);
                    if cancelled {
                        this.engine.is_loading = false;
                        this.history_load.begin();
                        cx.notify();
                        return false;
                    }
                    true
                })
                .unwrap_or(false);
            if !active || cancel_token.is_cancelled() {
                return;
            }
            if let Some(instruction) = system_instruction {
                messages.insert(0, Message::text(Role::System, instruction));
            }

            // 直接使用 ChatStreamProcessor 进行流式对话
            let mut rx = match ChatStreamProcessor::start(
                provider_id,
                Some(selected_model),
                messages,
                max_tokens as u32,
                temperature,
                cancel_token,
                global_provider_state,
                storage_manager.clone(),
            )
            .await
            {
                Ok(rx) => rx,
                Err(e) => {
                    if let Some(entity) = this.upgrade() {
                        let msg_id = assistant_msg_id.clone();
                        let error_msg = e.to_string();
                        let _ = cx.update(|cx| {
                            entity.update(cx, |this, cx| {
                                if !this.history_load.accepts(operation_generation) {
                                    return;
                                }
                                this.engine.set_message_error(&msg_id, error_msg);
                                this.engine.is_loading = false;
                                this.engine.cancel_token = None;
                                cx.notify();
                            });
                        });
                    }
                    return;
                }
            };

            // 处理流式事件
            while let Some(event) = rx.recv().await {
                match event {
                    StreamEvent::ContentDelta { delta } => {
                        if let Some(entity) = this.upgrade() {
                            let msg_id = assistant_msg_id.clone();
                            cx.update(|cx| {
                                entity.update(cx, |this, cx| {
                                    if !this.history_load.accepts(operation_generation) {
                                        return;
                                    }
                                    this.engine.append_streaming_content(&msg_id, &delta);
                                    cx.notify();
                                })
                            });
                        } else {
                            return;
                        }
                    }
                    StreamEvent::ReasoningDelta { delta } => {
                        if let Some(entity) = this.upgrade() {
                            let msg_id = assistant_msg_id.clone();
                            cx.update(|cx| {
                                entity.update(cx, |this, cx| {
                                    if !this.history_load.accepts(operation_generation) {
                                        return;
                                    }
                                    this.engine.append_streaming_reasoning(&msg_id, &delta);
                                    cx.notify();
                                })
                            });
                        } else {
                            return;
                        }
                    }
                    StreamEvent::Completed { full_content } => {
                        let accepted = this
                            .update(cx, |this, cx| {
                                if !this
                                    .send_preparation
                                    .begin_completion(&this.history_load, operation_generation)
                                {
                                    return false;
                                }
                                if this.history_load.accepts(operation_generation) {
                                    this.engine.cancel_token = None;
                                    cx.notify();
                                }
                                true
                            })
                            .unwrap_or(false);
                        if !accepted {
                            break;
                        }
                        let service = SessionService::new(storage_manager.clone());
                        let content_to_save = full_content.clone();
                        let save_result = repository_io(move || {
                            service.add_assistant_message(sid, content_to_save)
                        })
                        .await;
                        let save_error = completion_save_error(save_result);
                        let _ = this.update(cx, |this, cx| {
                            this.send_preparation.finish_completion(save_error);
                            if !this.history_load.accepts(operation_generation) {
                                if this.engine.session_id == Some(sid) {
                                    this.engine.is_loading = true;
                                    this.load_history_page(sid, None, cx);
                                }
                                cx.notify();
                                return;
                            }
                            this.engine
                                .finalize_streaming(&assistant_msg_id, full_content);
                            this.engine.is_loading = false;
                            this.engine.cancel_token = None;
                            cx.notify();
                        });
                        break;
                    }
                    StreamEvent::Error { message } => {
                        if let Some(entity) = this.upgrade() {
                            let msg_id = assistant_msg_id.clone();
                            cx.update(|cx| {
                                entity.update(cx, |this, cx| {
                                    if !this.history_load.accepts(operation_generation) {
                                        return;
                                    }
                                    this.engine.set_message_error(&msg_id, message);
                                    this.engine.is_loading = false;
                                    this.engine.cancel_token = None;
                                    cx.notify();
                                })
                            });
                        }
                        break;
                    }
                    StreamEvent::Cancelled => {
                        info!("Stream cancelled by user");
                        if let Some(entity) = this.upgrade() {
                            let _ = cx.update(|cx| {
                                entity.update(cx, |this, cx| {
                                    if !this.history_load.accepts(operation_generation) {
                                        return;
                                    }
                                    this.engine.is_loading = false;
                                    this.engine.cancel_token = None;
                                    cx.notify();
                                });
                            });
                        }
                        break;
                    }
                }
            }
        })
        .detach();
    }

    /// Agent 调度模式入口：通过 AgentDispatcher 路由并消费 AgentEvent 流
    fn send_via_agent(&mut self, content: String, cx: &mut Context<Self>) {
        let Some(provider_id_str) = self.engine.provider_id.clone() else {
            self.engine
                .push_assistant(t!("AiChat.select_provider_first").to_string());
            cx.notify();
            return;
        };

        let provider_id: i64 = match provider_id_str.parse() {
            Ok(id) => id,
            Err(_) => {
                self.engine
                    .push_assistant(t!("AiChat.invalid_provider_id").to_string());
                cx.notify();
                return;
            }
        };

        if !self.send_preparation.begin() {
            return;
        }
        let operation_generation = self.history_load.begin();
        self.loading_older_messages = false;

        let global_provider_state = cx.global::<GlobalProviderState>().clone();
        let storage_manager = cx.global::<GlobalStorageState>().storage.clone();
        let session_id = self.engine.session_id;
        let history_count = self.engine.model_settings.history_count;
        let provider_config = self.build_agent_provider_config(provider_id);

        // 添加用户消息到 UI 并创建助手消息占位符
        self.engine.push_user_message(content.clone());
        let assistant_msg_id = self.engine.push_streaming_assistant();

        self.engine.is_loading = true;

        let cancel_token = CancellationToken::new();
        self.engine.cancel_token = Some(cancel_token.clone());
        self.scroll_messages_to_bottom();
        cx.notify();

        let registry = cx.global::<AgentRegistry>().clone();
        let mut affinity = self.session_affinity.clone();

        cx.spawn(async move |this, cx: &mut AsyncApp| {
            let prepared = Self::prepare_send(
                storage_manager.clone(),
                session_id,
                provider_id_str,
                content.clone(),
                history_count,
                true,
            )
            .await;
            let cancelled = this
                .update(cx, |this, _| this.send_preparation.finish())
                .unwrap_or(true);
            let (sid, history) = match prepared {
                Ok(value) => value,
                Err(error) => {
                    let _ = this.update(cx, |this, cx| {
                        if !this.history_load.accepts(operation_generation) {
                            return;
                        }
                        if !cancelled {
                            this.engine
                                .set_message_error(&assistant_msg_id, error.to_string());
                        }
                        this.engine.is_loading = false;
                        this.engine.cancel_token = None;
                        cx.notify();
                    });
                    return;
                }
            };
            let session_id = Some(sid);
            let active = this
                .update(cx, |this, cx| {
                    if !this.history_load.accepts(operation_generation) {
                        return false;
                    }
                    this.engine.session_id = session_id;
                    this.load_history_sessions(cx);
                    if cancelled {
                        this.engine.is_loading = false;
                        this.history_load.begin();
                        cx.notify();
                        return false;
                    }
                    true
                })
                .unwrap_or(false);
            if !active || cancel_token.is_cancelled() {
                return;
            }

            let mut ctx_agent = AgentContext::new(
                content,
                history,
                provider_config,
                global_provider_state,
                storage_manager.clone(),
                cancel_token,
            )
            .with_session_id(session_id);

            // 注入外部能力（如终端操作句柄）
            if let Some(entity) = this.upgrade() {
                cx.update(|cx| {
                    entity.update(cx, |this, _cx| {
                        if !this.history_load.accepts(operation_generation) {
                            return;
                        }
                        for injector in &this.capability_injectors {
                            injector(&mut ctx_agent);
                        }
                    });
                });
            }

            // 关键：把 dispatch 整体放到 tokio worker 线程上执行。
            //
            // 背景：AgentDispatcher::dispatch → IntentRouter::route 会在调用线程上
            // 同步 .await provider.chat()，最终走到 reqwest 的 tokio::time::sleep，
            // 该调用要求"当前线程处于 tokio reactor 上下文"。GPUI 主线程（foreground
            // executor）不在 tokio runtime 内，没有 reactor 上下文——直接在主线程
            // await 会触发 "there is no reactor running" panic。
            //
            // 旧代码用 `tokio_handle.enter()` 在主线程伪注入 reactor 上下文来规避，
            // 但 EnterGuard 是 thread-local 且要求 LIFO 释放；本 async block 内存在
            // 嵌套的 cx.spawn 子任务（保存助手消息），子任务也在主线程 poll，会
            // 破坏 EnterGuard 的释放顺序，触发 "dropped out of order" panic。
            // 多 AI 助手并发时这一冲突尤其频繁。
            //
            // 正解：用 Tokio::spawn（通过全局 runtime Handle 提交，不依赖 current
            // context）把 dispatch 派到 tokio multi-threaded runtime 的 worker 线程。
            // worker 线程自带 reactor 上下文，reqwest 的 sleep 正常工作；dispatch
            // 内部既有/后续的 tokio::spawn 也在 worker 上 Handle::current() 成功。
            // registry / affinity / ctx_agent 均为 owned 且 Send，可安全跨线程 move。
            // 返回的 mpsc::Receiver<AgentEvent> 是 Send，回传主线程消费即可。
            let dispatch_task = Tokio::spawn(cx, async move {
                let rx = AgentDispatcher::dispatch(ctx_agent, &registry, &mut affinity).await;
                (rx, affinity)
            });

            let (mut rx, affinity) = match dispatch_task.await {
                Ok((rx, affinity)) => (rx, affinity),
                Err(join_err) => {
                    if let Some(entity) = this.upgrade() {
                        let msg_id = assistant_msg_id.clone();
                        let error_msg =
                            t!("AiChat.agent_dispatch_failed", error = join_err.to_string())
                                .to_string();
                        let _ = cx.update(|cx| {
                            entity.update(cx, |this, cx| {
                                if !this.history_load.accepts(operation_generation) {
                                    return;
                                }
                                this.engine.set_message_error(&msg_id, error_msg);
                                this.engine.is_loading = false;
                                this.engine.cancel_token = None;
                                cx.notify();
                            });
                        });
                    }
                    return;
                }
            };

            // 回写亲和性状态
            if let Some(entity) = this.upgrade() {
                let affinity_clone = affinity.clone();
                cx.update(|cx| {
                    entity.update(cx, |this, _cx| {
                        if !this.history_load.accepts(operation_generation) {
                            return;
                        }
                        this.session_affinity = affinity_clone;
                    });
                });
            }

            // __AGENT_EVENT_LOOP__
            let mut full_content = String::new();
            let mut last_refresh = std::time::Instant::now();
            while let Some(event) = rx.recv().await {
                match event {
                    AgentEvent::Progress(stage) => {
                        if let Some(entity) = this.upgrade() {
                            let msg_id = assistant_msg_id.clone();
                            cx.update(|cx| {
                                entity.update(cx, |this, cx| {
                                    if !this.history_load.accepts(operation_generation) {
                                        return;
                                    }
                                    if let Some(msg) =
                                        this.engine.messages.iter_mut().find(|m| m.id == msg_id)
                                    {
                                        msg.variant = MessageVariant::Status {
                                            title: stage,
                                            is_done: false,
                                        };
                                    }
                                    cx.notify();
                                });
                            });
                        } else {
                            return;
                        }
                    }
                    AgentEvent::TextDelta(delta) => {
                        full_content.push_str(&delta);
                        let refresh =
                            last_refresh.elapsed() >= std::time::Duration::from_millis(50);
                        if refresh {
                            last_refresh = std::time::Instant::now();
                        }
                        if let Some(entity) = this.upgrade() {
                            let msg_id = assistant_msg_id.clone();
                            cx.update(|cx| {
                                entity.update(cx, |this, cx| {
                                    if !this.history_load.accepts(operation_generation) {
                                        return;
                                    }
                                    this.engine.append_streaming_content(&msg_id, &delta);
                                    if refresh {
                                        cx.notify();
                                    }
                                });
                            });
                        } else {
                            return;
                        }
                    }
                    AgentEvent::ReasoningDelta(delta) => {
                        let refresh =
                            last_refresh.elapsed() >= std::time::Duration::from_millis(50);
                        if refresh {
                            last_refresh = std::time::Instant::now();
                        }
                        if let Some(entity) = this.upgrade() {
                            let msg_id = assistant_msg_id.clone();
                            cx.update(|cx| {
                                entity.update(cx, |this, cx| {
                                    if !this.history_load.accepts(operation_generation) {
                                        return;
                                    }
                                    this.engine.append_streaming_reasoning(&msg_id, &delta);
                                    if refresh {
                                        cx.notify();
                                    }
                                });
                            });
                        } else {
                            return;
                        }
                    }
                    AgentEvent::ToolCallStarted {
                        call_id,
                        name,
                        seq,
                        title,
                        args_summary,
                    } => {
                        if let Some(entity) = this.upgrade() {
                            let msg_id = assistant_msg_id.clone();
                            cx.update(|cx| {
                                entity.update(cx, |this, cx| {
                                    if !this.history_load.accepts(operation_generation) {
                                        return;
                                    }
                                    this.insert_tool_call_message(
                                        &msg_id,
                                        call_id,
                                        name,
                                        seq,
                                        title,
                                        args_summary,
                                    );
                                    cx.notify();
                                });
                            });
                        } else {
                            return;
                        }
                    }
                    AgentEvent::ToolCallFinished {
                        call_id,
                        ok,
                        output,
                    } => {
                        if let Some(entity) = this.upgrade() {
                            cx.update(|cx| {
                                entity.update(cx, |this, cx| {
                                    if !this.history_load.accepts(operation_generation) {
                                        return;
                                    }
                                    this.update_tool_call_message(&call_id, ok, output);
                                    cx.notify();
                                });
                            });
                        } else {
                            return;
                        }
                    }
                    AgentEvent::Completed(result) => {
                        let accepted = this
                            .update(cx, |this, cx| {
                                if !this
                                    .send_preparation
                                    .begin_completion(&this.history_load, operation_generation)
                                {
                                    return false;
                                }
                                if this.history_load.accepts(operation_generation) {
                                    this.engine.cancel_token = None;
                                    cx.notify();
                                }
                                true
                            })
                            .unwrap_or(false);
                        if !accepted {
                            break;
                        }
                        let final_content = if result.content.is_empty() {
                            full_content
                        } else {
                            result.content
                        };
                        let display_content = strip_tool_record_blocks(&final_content);
                        let service = SessionService::new(storage_manager.clone());
                        let save_result = repository_io(move || {
                            service.add_assistant_message(sid, final_content)
                        })
                        .await;
                        let save_error = completion_save_error(save_result);
                        let _ = this.update(cx, |this, cx| {
                            this.send_preparation.finish_completion(save_error);
                            if !this.history_load.accepts(operation_generation) {
                                if this.engine.session_id == Some(sid) {
                                    this.engine.is_loading = true;
                                    this.load_history_page(sid, None, cx);
                                }
                                cx.notify();
                                return;
                            }
                            this.engine
                                .finalize_streaming(&assistant_msg_id, display_content);
                            this.engine.is_loading = false;
                            this.engine.cancel_token = None;
                            cx.notify();
                        });
                        break;
                    }
                    AgentEvent::Error(message) => {
                        if let Some(entity) = this.upgrade() {
                            let msg_id = assistant_msg_id.clone();
                            cx.update(|cx| {
                                entity.update(cx, |this, cx| {
                                    if !this.history_load.accepts(operation_generation) {
                                        return;
                                    }
                                    this.engine.set_message_error(&msg_id, message);
                                    this.engine.is_loading = false;
                                    this.engine.cancel_token = None;
                                    cx.notify();
                                });
                            });
                        }
                        break;
                    }
                    AgentEvent::Cancelled => {
                        info!("Agent run cancelled by user");
                        if let Some(entity) = this.upgrade() {
                            let msg_id = assistant_msg_id.clone();
                            cx.update(|cx| {
                                entity.update(cx, |this, cx| {
                                    if !this.history_load.accepts(operation_generation) {
                                        return;
                                    }
                                    if !full_content.is_empty() {
                                        this.engine
                                            .finalize_streaming(&msg_id, full_content.clone());
                                    }
                                    this.engine.is_loading = false;
                                    this.engine.cancel_token = None;
                                    cx.notify();
                                });
                            });
                        }
                        break;
                    }
                }
            }
        })
        .detach();
    }

    /// 构建 Agent 调度使用的 ProviderConfig（基础配置 + 用户选择覆盖）
    fn build_agent_provider_config(&self, provider_id: i64) -> ProviderConfig {
        let base = self
            .engine
            .provider_configs
            .iter()
            .find(|c| c.id == provider_id)
            .cloned()
            .unwrap_or_default();
        ProviderConfig {
            model: self.engine.selected_model.clone().unwrap_or(base.model),
            // 0 表示不限制，传 None 让 Provider 使用默认值
            max_tokens: (self.engine.model_settings.max_tokens > 0)
                .then_some(self.engine.model_settings.max_tokens as i32),
            temperature: Some(self.engine.model_settings.temperature),
            ..base
        }
    }

    /// 构建发送给 Agent 的历史消息（从 DB 读取、按条数截断、去除末尾重复输入）
    ///
    /// 关键：还原结构化工具消息对。DB 中 role='assistant' 且 tool_calls_json 非空的消息
    /// 重建为带 `tool_calls` 的 assistant 消息；role='tool' 的消息重建为带 `tool_call_id`
    /// 的 tool 结果消息。这样下一轮 LLM 请求能拿到完整的工具调用上下文，避免多轮任务
    /// 时模型丢失中间过程而重复执行或答非所问。
    fn build_agent_history_messages(
        storage_manager: &StorageManager,
        session_id: Option<i64>,
        history_count: usize,
        content: &str,
    ) -> Vec<Message> {
        let mut messages: Vec<Message> = match session_id {
            Some(sid) => match storage_manager.get::<MessageRepository>() {
                Some(repo) => {
                    // 下推 LIMIT：只取最近 history_count 条（0 表示不携带历史）
                    match repo.list_by_session_limit(
                        sid,
                        i32::try_from(history_count).unwrap_or(i32::MAX),
                    ) {
                        Ok(rows) => rows.iter().map(chat_message_to_llm_message).collect(),
                        Err(_) => vec![Message::text(Role::User, content)],
                    }
                }
                None => vec![Message::text(Role::User, content)],
            },
            None => vec![Message::text(Role::User, content)],
        };
        // A bounded history page may start inside a tool-call group. Those leading
        // results have no assistant call in this request and must be omitted.
        let orphan_prefix = messages
            .iter()
            .take_while(|message| message.role == Role::Tool)
            .count();
        messages.drain(..orphan_prefix);
        // 去掉末尾与当前输入重复的用户消息（user_input 由 AgentContext 单独携带）
        if messages
            .last()
            .is_some_and(|m| m.role == Role::User && m.content_as_text() == content)
        {
            messages.pop();
        }
        messages
    }

    /// 在流式占位消息之前插入工具调用卡片，保持助手回复始终位于执行过程下方
    fn insert_tool_call_message(
        &mut self,
        assistant_msg_id: &str,
        call_id: String,
        name: String,
        seq: u32,
        title: String,
        args_summary: String,
    ) {
        let msg = ChatMessageUI::tool_call(call_id, name, seq, title, args_summary);
        self.sync_message_list_count();
        match self
            .engine
            .messages
            .iter()
            .position(|m| m.id == assistant_msg_id)
        {
            Some(pos) => {
                let row = pos + 1;
                self.message_list.splice(row..row, 1);
                self.engine.messages.insert(pos, msg);
            }
            None => self.engine.messages.push(msg),
        }
    }

    /// 更新工具调用卡片的最终状态与输出摘要
    fn update_tool_call_message(&mut self, call_id: &str, ok: bool, output: String) {
        for msg in self.engine.messages.iter_mut().rev() {
            if let MessageVariant::ToolCall {
                call_id: id,
                status,
                output: out,
                ..
            } = &mut msg.variant
                && id == call_id
            {
                *status = if ok {
                    ToolCallStatus::Success
                } else {
                    ToolCallStatus::Failed
                };
                *out = output;
                return;
            }
        }
    }

    fn render_header(&self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let border = self.border(cx);
        let muted = self.muted(cx);
        let fg = self.foreground(cx);
        let session_list = self.session_list.clone();

        h_flex()
            .flex_shrink_0()
            .w_full()
            .px_1()
            .py_1()
            .border_b_1()
            .border_color(border)
            .bg(muted)
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_sm()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(fg)
                    .child(t!("AiChat.title").to_string()),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("new-session")
                            .icon(IconName::Plus)
                            .ghost()
                            .small()
                            .on_click(cx.listener(|this, _event, _window, cx| {
                                this.start_new_session(cx);
                            })),
                    )
                    .child(
                        Popover::new("history-popover")
                            .anchor(Corner::TopRight)
                            .p_0()
                            .open(self.history_popover_open)
                            .on_open_change(cx.listener(|this, open, window, cx| {
                                this.history_popover_open = *open;
                                if *open {
                                    this.update_session_list(window, cx);
                                    this.load_history_sessions(cx);
                                }
                                cx.notify();
                            }))
                            .when_some(session_list.as_ref(), |popover, list| {
                                popover.track_focus(&list.focus_handle(cx))
                            })
                            .trigger(
                                Button::new("history")
                                    .icon(IconName::BookOpen)
                                    .ghost()
                                    .small(),
                            )
                            .when_some(session_list, |popover, list| {
                                popover.child(
                                    List::new(&list)
                                        .w(px(280.0))
                                        .max_h(px(350.0))
                                        .border_1()
                                        .border_color(border)
                                        .rounded(cx.theme().radius),
                                )
                            }),
                    )
                    .child(
                        Button::new("close-panel")
                            .icon(IconName::Close)
                            .ghost()
                            .small()
                            .on_click(cx.listener(|_this, _event, _window, cx| {
                                cx.emit(AiChatPanelEvent::Close);
                            })),
                    ),
            )
    }

    fn sync_message_list_count(&self) {
        let count = self.engine.messages.len() + 1;
        let previous = self.message_list.item_count();
        if previous < count {
            self.message_list
                .splice(previous..previous, count - previous);
        } else if previous > count {
            self.message_list.splice(count..previous, 0);
        }
    }

    fn scroll_messages_to_bottom(&self) {
        self.sync_message_list_count();
        self.message_list.scroll_to(ListOffset {
            item_ix: self.message_list.item_count(),
            offset_in_item: px(0.),
        });
    }

    fn render_messages(&self, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_message_list_count();
        let entity = cx.weak_entity();
        let code_block_actions = self.engine.code_block_actions.clone();
        let code_block_renderer = self.code_block_renderer.clone();
        let has_older = self.has_older_messages;
        let loading = self.loading_older_messages || self.engine.is_loading;

        list(self.message_list.clone(), move |row, window, cx| {
            if row == 0 {
                return div()
                    .when(has_older, |row| {
                        row.pb_4().child(
                            Button::new("chat-load-older")
                                .label(t!("AiChat.load_older_messages").to_string())
                                .ghost()
                                .small()
                                .disabled(loading)
                                .on_click({
                                    let entity = entity.clone();
                                    move |_, _, cx| {
                                        let _ = entity
                                            .update(cx, |this, cx| this.load_older_messages(cx));
                                    }
                                }),
                        )
                    })
                    .into_any_element();
            }

            let Some(message) = entity
                .upgrade()
                .and_then(|panel| panel.read(cx).engine.messages.get(row - 1).cloned())
            else {
                return div().into_any_element();
            };
            div()
                .w_full()
                .pb_4()
                .child(ChatMessageRenderer::render_message(
                    &message,
                    &code_block_actions,
                    code_block_renderer.clone(),
                    window,
                    cx,
                ))
                .into_any_element()
        })
        .flex_1()
        .min_h_0()
        .w_full()
        .p_1()
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.engine.is_loading || self.send_preparation.is_pending() {
            return;
        }
        let content = self.ai_input_state.read(cx).value().to_string();
        if content.trim().is_empty() {
            return;
        }
        self.history.push_local(content.clone());
        self.send_message(content, cx);
        self.ai_input_state.update(cx, |state, cx| {
            state.set_value("", window, cx);
        });
    }

    /// AiChatPanel 的 HistoryPrev 处理器（与 AIInput 类似但用 InputState 直读）。
    fn handle_recall_previous(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Ctrl-R 搜索模式下：↑/↓ 在 matches 中导航（M8）
        if self.history.is_searching() {
            let action = self.history.search_prev();
            self.apply_history_action_ai_chat(action, window, cx);
            return;
        }
        let state = self.ai_input_state.read(cx);
        if state.ime_marked_range().is_some() {
            return;
        }
        let sel = state.selection();
        if !sel.is_empty() {
            cx.propagate();
            return;
        }
        let text = state.text().to_string();
        let offset = sel.start;
        if !is_at_first_line_top(&text, offset) {
            cx.propagate();
            return;
        }
        // 切换前先落定临时副本到当前 history[cursor]
        self.history.apply_pending_edit(&text);
        let action = self.history.recall_previous(&text);
        self.apply_history_action_ai_chat(action, window, cx);
    }

    /// AiChatPanel 的 HistoryNext 处理器。
    fn handle_recall_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Ctrl-R 搜索模式下：↑/↓ 在 matches 中导航（M8）
        if self.history.is_searching() {
            let action = self.history.search_next();
            self.apply_history_action_ai_chat(action, window, cx);
            return;
        }
        let state = self.ai_input_state.read(cx);
        if state.ime_marked_range().is_some() {
            return;
        }
        let sel = state.selection();
        if !sel.is_empty() {
            cx.propagate();
            return;
        }
        let text = state.text().to_string();
        let offset = sel.start;
        if !is_at_last_line_bottom(&text, offset) {
            cx.propagate();
            return;
        }
        // 切换前先落定临时副本到当前 history[cursor]
        self.history.apply_pending_edit(&text);
        let action = self.history.recall_next();
        self.apply_history_action_ai_chat(action, window, cx);
    }

    /// AiChatPanel 的 ESC 处理器：清空输入框 + 复位（history 不变）。
    ///
    /// **三重守卫**（Round 4 P1-1 修复）：搜索态 / IME 组合 / 非浏览态都 propagate 不接管，
    /// 避免误触丢失用户正在编辑的内容。
    fn handle_recall_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.history.is_searching() {
            cx.propagate();
            return;
        }
        let state = self.ai_input_state.read(cx);
        if state.ime_marked_range().is_some() {
            return;
        }
        if !self.history.is_browsing() {
            cx.propagate();
            return;
        }
        self.history.escape();
        self.ai_input_state.update(cx, |state, cx| {
            state.set_value("", window, cx);
        });
        cx.notify();
    }

    fn apply_history_action_ai_chat(
        &mut self,
        action: HistoryAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            HistoryAction::SetValue(v)
            | HistoryAction::RestoreDraft(v)
            | HistoryAction::ApplyMatch(v) => {
                self.ai_input_state.update(cx, |s, cx| {
                    s.set_value(v, window, cx);
                });
            }
            HistoryAction::Noop => {
                cx.propagate();
            }
        }
        cx.notify();
    }

    fn render_input(&self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let border = self.border(cx);
        let bg = self.background(cx);
        let muted = self.muted(cx);

        // 历史记录 listener 注册到 Render 阶段的 div 容器上（cx.listener 闭包在
        // element.interactivity 注册，paint phase 转移到 DispatchNode，dispatch_key
        // 时按 dispatch_path 调用）。
        let prev_listener = cx.listener(|this: &mut Self, _: &HistoryPrev, window, cx| {
            this.handle_recall_previous(window, cx);
        });
        let next_listener = cx.listener(|this: &mut Self, _: &HistoryNext, window, cx| {
            this.handle_recall_next(window, cx);
        });
        let search_listener = cx.listener(|this: &mut Self, _: &HistorySearch, _window, _cx| {
            this.history.enter_search();
        });
        let escape_listener = cx.listener(|this: &mut Self, _: &HistoryEscape, window, cx| {
            this.handle_recall_escape(window, cx);
        });

        let mut container = v_flex()
            .flex_shrink_0()
            .w_full()
            .px_1()
            .py_1()
            .gap_1()
            .border_t_1()
            .border_color(border)
            .bg(bg)
            // 注册 key context 以匹配 bind_keys 中声明的 "AiChatPanel" focus context
            .key_context("AiChatPanel")
            // 历史记录 listener：dispatch_path 中该 container 在 focus_handle 祖父位置
            .on_action(prev_listener)
            .on_action(next_listener)
            .on_action(search_listener)
            .on_action(escape_listener);

        // 浏览态：上方显示 inline 灰色预览（M7；§4.3.6 超长截断由 InputHistory::preview_text 处理）
        if let Some(preview) = self.history.preview_text() {
            container = container.child(
                div()
                    .px_2()
                    .pb_1()
                    .text_color(cx.theme().muted_foreground)
                    .opacity(0.5)
                    .child(preview),
            );
        }

        container
            // 输入框
            .child(
                Input::new(&self.ai_input_state)
                    .w_full()
                    .with_size(Size::Large)
                    .bordered(false)
                    .appearance(false)
                    .bg(muted)
                    .rounded(cx.theme().radius),
            )
            // 底部工具栏
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .child(
                        h_flex()
                            .flex_1()
                            .gap_2()
                            .min_w_0()
                            .overflow_hidden()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(self.provider_select_state.render(cx)),
                            )
                            // 模型设置按钮
                            .child({
                                let settings_panel = self.settings_panel.clone();
                                Popover::new("model-settings-popover")
                                    .anchor(Corner::BottomLeft)
                                    .trigger(
                                        Button::new("model-settings-btn")
                                            .icon(IconName::Settings)
                                            .ghost()
                                            .with_size(Size::Small),
                                    )
                                    .content(move |_state, _window, _cx| settings_panel.clone())
                            }),
                    )
                    .child(if self.can_cancel() {
                        // 加载中显示终止按钮
                        Button::new("cancel")
                            .with_size(Size::Small)
                            .danger()
                            .icon(IconName::CircleX)
                            .label(t!("AiChat.cancel").to_string())
                            .on_click(cx.listener(|this, _, _window, cx| {
                                this.cancel_current_operation(cx);
                            }))
                    } else {
                        // 正常状态显示发送按钮
                        Button::new("send")
                            .with_size(Size::Small)
                            .primary()
                            .icon(IconName::ArrowRight)
                            .label(t!("AiChat.send").to_string())
                            .disabled(self.engine.is_loading || self.send_preparation.is_pending())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.submit(window, cx);
                            }))
                    }),
            )
    }
}

impl EventEmitter<AiChatPanelEvent> for AiChatPanel {}

impl Focusable for AiChatPanel {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl SessionListHost for AiChatPanel {
    fn on_session_select(&mut self, session_id: i64, cx: &mut Context<Self>) {
        self.load_session(session_id, cx);
    }

    fn on_session_edit(
        &mut self,
        session_id: i64,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.start_rename_session(session_id, name, window, cx);
    }

    fn on_session_delete(&mut self, session_id: i64, cx: &mut Context<Self>) {
        self.delete_session(session_id, cx);
    }

    fn is_current_session(&self, session_id: i64) -> bool {
        self.engine.session_id == Some(session_id)
    }

    fn on_session_list_confirm(&mut self, cx: &mut Context<Self>) {
        self.history_popover_open = false;
        cx.notify();
    }

    fn on_session_list_cancel(&mut self, cx: &mut Context<Self>) {
        self.history_popover_open = false;
        cx.notify();
    }
}

impl Render for AiChatPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_logged_in = GlobalCloudUser::is_logged_in(cx);
        if is_logged_in != self.is_logged_in {
            self.is_logged_in = is_logged_in;
            self.load_providers(cx);
        }

        let bg_color = self.background(cx);
        let fg_color = self.foreground(cx);

        div().size_full().child(
            v_flex()
                .size_full()
                .bg(bg_color)
                .text_color(fg_color)
                .child(self.render_header(window, cx))
                .when_some(
                    self.send_preparation.completion_error().map(str::to_owned),
                    |this, error| {
                        this.child(
                            h_flex()
                                .px_3()
                                .py_2()
                                .gap_2()
                                .text_sm()
                                .text_color(cx.theme().danger)
                                .child(div().flex_1().child(error))
                                .child(
                                    Button::new("dismiss-chat-save-error")
                                        .icon(IconName::Close)
                                        .ghost()
                                        .small()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.send_preparation.dismiss_completion_error();
                                            cx.notify();
                                        })),
                                ),
                        )
                    },
                )
                .child(self.render_messages(cx))
                .child(self.render_input(window, cx)),
        )
    }
}

/// 剥离内容中的 omnihub-tool fenced 记录块（实时会话已由独立卡片展示，避免重复渲染）
fn strip_tool_record_blocks(content: &str) -> String {
    let mut out = String::with_capacity(content.len());
    let mut in_block = false;
    for line in content.lines() {
        let trimmed = line.trim_start();
        if !in_block && trimmed.starts_with("```omnihub-tool") {
            in_block = true;
            continue;
        }
        if in_block {
            if trimmed.starts_with("```") {
                in_block = false;
            }
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out.trim_end().to_string()
}

/// 把持久化的 `ChatMessage` 还原为发送给 LLM 的 `Message`。
///
/// - role='assistant' 且 `tool_calls_json` 非空：重建带 `tool_calls` 的 assistant 消息
///   （OpenAI 协议要求的 assistant tool_calls 消息）；
/// - role='tool'：重建带 `tool_call_id` 的 tool 结果消息；
/// - 其他：按 role 构造普通文本消息。
///
/// `tool_calls_json` 反序列化失败时降级为纯文本 assistant 消息（不丢消息，仅丢工具结构），
/// 并记 warn 日志便于诊断。
fn chat_message_to_llm_message(msg: &ChatMessage) -> Message {
    let role = match msg.role.as_str() {
        "user" => Role::User,
        "assistant" => Role::Assistant,
        "system" => Role::System,
        "tool" => Role::Tool,
        _ => Role::User,
    };
    let mut message = Message::text(role, &msg.content);
    if let Some(json) = msg.tool_calls_json.as_deref() {
        match serde_json::from_str::<Vec<ToolCall>>(json) {
            Ok(tool_calls) if !tool_calls.is_empty() => {
                message.tool_calls = Some(tool_calls);
            }
            Ok(_) => {} // 空数组，保持纯文本
            Err(err) => {
                tracing::warn!(
                    "{}",
                    t!(
                        "AiChat.log_tool_calls_deserialize_failed",
                        error = err.to_string()
                    )
                );
            }
        }
    }
    if let Some(call_id) = msg.tool_call_id.as_deref() {
        message.tool_call_id = Some(call_id.to_string());
    }
    message
}

fn prepend_history_page(
    list: &MessageListState,
    older: &mut Vec<ChatMessageUI>,
    current: &mut Vec<ChatMessageUI>,
) {
    // The load button owns row 0. Inserting at row 1 moves existing message anchors.
    list.splice(1..1, older.len());
    older.append(current);
}

#[cfg(test)]
// Test setup and assertions intentionally fail fast when an invariant is broken.
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    include!("completion_tests.rs");

    #[test]
    fn prepending_history_preserves_the_visible_message_and_offset() {
        let list = MessageListState::new(3, ListAlignment::Bottom, px(240.));
        list.scroll_to(ListOffset {
            item_ix: 2,
            offset_in_item: px(12.),
        });
        let make_message =
            |id: &str| ChatMessageUI::tool_call(id, "test", 1, String::new(), String::new());
        let mut current = vec![make_message("first"), make_message("visible")];
        let visible_id = current[1].id.clone();
        let mut older = vec![make_message("older")];
        prepend_history_page(&list, &mut older, &mut current);
        let anchor = list.logical_scroll_top();
        assert_eq!(list.item_count(), older.len() + 1);
        assert_eq!(anchor.offset_in_item, px(12.));
        assert_eq!(older[anchor.item_ix - 1].id, visible_id);
    }

    fn temp_storage() -> StorageManager {
        let path =
            std::env::temp_dir().join(format!("omnihub-ai-chat-test-{}.db", uuid::Uuid::new_v4()));
        StorageManager::with_path(&path).expect("创建测试存储失败")
    }

    /// history_count=0 时不携带任何历史消息
    #[test]
    fn agent_history_count_zero_carries_nothing() {
        let storage = temp_storage();
        let history = AiChatPanel::build_agent_history_messages(&storage, None, 0, "你好");
        assert!(history.is_empty());
    }

    #[test]
    fn prepared_send_persists_user_before_loading_model_history() {
        let storage = temp_storage();
        storage.register(SessionRepository::new(storage.connection()));
        storage.register(MessageRepository::new(storage.connection()));
        let (sid, history) = smol::block_on(AiChatPanel::prepare_send(
            storage.clone(),
            None,
            "provider".into(),
            "first".into(),
            10,
            false,
        ))
        .unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].content_as_text(), "first");
        SessionService::new(storage.clone())
            .add_assistant_message(sid, "reply".into())
            .unwrap();
        let (next_sid, history) = smol::block_on(AiChatPanel::prepare_send(
            storage.clone(),
            Some(sid),
            "provider".into(),
            "second".into(),
            10,
            true,
        ))
        .unwrap();
        assert_eq!(next_sid, sid);
        assert_eq!(
            history
                .iter()
                .map(Message::content_as_text)
                .collect::<Vec<_>>(),
            vec!["first", "reply"]
        );
        let rows = storage
            .get::<MessageRepository>()
            .unwrap()
            .list_by_session(sid)
            .unwrap();
        assert_eq!(
            rows.iter().map(|m| m.content.as_str()).collect::<Vec<_>>(),
            vec!["first", "reply", "second"]
        );
    }

    #[test]
    fn cancelled_preparation_blocks_retry_until_saved_session_is_known() {
        let storage = temp_storage();
        storage.register(SessionRepository::new(storage.connection()));
        storage.register(MessageRepository::new(storage.connection()));
        let mut gate = super::super::services::SendPreparationState::default();
        assert!(gate.begin());
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let worker_storage = storage.clone();
        let worker = std::thread::spawn(move || {
            started_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            smol::block_on(AiChatPanel::prepare_send(
                worker_storage,
                None,
                "provider".into(),
                "A".into(),
                10,
                false,
            ))
            .unwrap()
        });
        started_rx.recv().unwrap();
        assert!(gate.cancel());
        let retry_allowed = gate.begin();
        release_tx.send(()).unwrap();
        let (sid, _) = worker.join().unwrap();
        assert!(
            !retry_allowed,
            "cancelled blocking I/O must finish before another send can start"
        );
        assert!(gate.finish());
        assert!(gate.begin());
        let (same_sid, _) = smol::block_on(AiChatPanel::prepare_send(
            storage.clone(),
            Some(sid),
            "provider".into(),
            "B".into(),
            10,
            false,
        ))
        .unwrap();
        assert_eq!(same_sid, sid);
        let rows = storage
            .get::<MessageRepository>()
            .unwrap()
            .list_by_session(sid)
            .unwrap();
        assert_eq!(
            rows.iter().map(|m| m.content.as_str()).collect::<Vec<_>>(),
            ["A", "B"]
        );
        assert_eq!(
            storage
                .get::<SessionRepository>()
                .unwrap()
                .list()
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn model_history_drops_orphan_tool_result_at_page_boundary() {
        let storage = temp_storage();
        storage.register(SessionRepository::new(storage.connection()));
        storage.register(MessageRepository::new(storage.connection()));
        let sid = storage
            .get::<SessionRepository>()
            .unwrap()
            .insert(&mut crate::llm::chat_history::ChatSession::new(
                "tools".into(),
                "provider".into(),
            ))
            .unwrap();
        let repo = storage.get::<MessageRepository>().unwrap();
        repo.insert(&mut ChatMessage::assistant_tool_calls(
            sid,
            "".into(),
            "[]".into(),
        ))
        .unwrap();
        repo.insert(&mut ChatMessage::tool_result(
            sid,
            "call".into(),
            "result".into(),
        ))
        .unwrap();
        repo.insert(&mut ChatMessage::user(sid, "next".into()))
            .unwrap();
        let history = AiChatPanel::build_agent_history_messages(&storage, Some(sid), 2, "next");
        assert!(
            history.is_empty(),
            "a truncated tool result must not reach the model without its assistant call"
        );
    }

    /// 末尾与当前输入重复的用户消息会被去除（user_input 由 AgentContext 单独携带）
    #[test]
    fn agent_history_dedups_trailing_current_input() {
        let storage = temp_storage();
        // 无会话时历史仅含当前输入一条，去重后应为空
        let history = AiChatPanel::build_agent_history_messages(&storage, None, 10, "你好");
        assert!(history.is_empty());
    }

    /// 剥离 omnihub-tool 记录块，保留其余正文
    #[test]
    fn strip_removes_tool_record_blocks() {
        let content = "结论如下\n```omnihub-tool\n{\"name\":\"write\"}\n```\n补充说明";
        assert_eq!(strip_tool_record_blocks(content), "结论如下\n补充说明");
    }

    /// 普通 fenced 代码块不受影响
    #[test]
    fn strip_keeps_normal_code_blocks() {
        let content = "```bash\nls -la\n```";
        assert_eq!(strip_tool_record_blocks(content), "```bash\nls -la\n```");
    }

    /// 未闭合的记录块剥离到文末，且输入无记录块时原样返回
    #[test]
    fn strip_handles_unclosed_block_and_passthrough() {
        assert_eq!(
            strip_tool_record_blocks("前文\n```omnihub-tool\n{\"name\":\"x\"}"),
            "前文"
        );
        assert_eq!(strip_tool_record_blocks("纯文本"), "纯文本");
    }

    /// 工具调用中间态往返回归：run_loop 持久化的 assistant(tool_calls) + tool(result)
    /// 消息对，重建后必须还原为结构等价、顺序正确的消息序列。
    /// 回归背景：created_at 为秒级精度，工具消息对几乎必然同秒落库，
    /// 若排序缺少 id 平局裁决，tool 结果可能先于其 assistant 工具调用消息被重建。
    #[test]
    fn agent_history_roundtrips_structured_tool_messages() {
        use crate::storage::traits::Repository;

        let storage = temp_storage();
        // 复刻 llm::storage::init 的注册；init 依赖 GPUI App 上下文，测试内直接注册等价仓库
        storage.register(SessionRepository::new(storage.connection()));
        storage.register(MessageRepository::new(storage.connection()));
        // chat_messages 外键指向 chat_sessions，先创建会话再落消息
        let session_repo = storage
            .get::<SessionRepository>()
            .expect("SessionRepository 应已注册");
        let mut session = crate::llm::chat_history::ChatSession::new(
            "工具消息对往返测试".to_string(),
            "test-provider".to_string(),
        );
        let sid = session_repo.insert(&mut session).expect("创建会话失败");
        let repo = storage
            .get::<MessageRepository>()
            .expect("MessageRepository 应已注册");

        // 普通用户消息（tool_call_id / tool_calls_json 均为 NULL，覆盖旧行 NULL 回落）
        let mut user_msg = ChatMessage::user(sid, "列出文件".to_string());
        repo.insert(&mut user_msg).expect("插入用户消息失败");

        // 模拟 run_loop 的持久化路径：assistant(tool_calls) → tool(result)
        let tool_calls = vec![ToolCall {
            id: "call-1".to_string(),
            call_type: "function".to_string(),
            function: llm_connector::types::FunctionCall {
                name: "write_to_terminal".to_string(),
                arguments: r#"{"command":"ls -la"}"#.to_string(),
                ..Default::default()
            },
            ..Default::default()
        }];
        let tool_calls_json = serde_json::to_string(&tool_calls).expect("序列化失败");
        let mut assistant_msg =
            ChatMessage::assistant_tool_calls(sid, "执行写入".to_string(), tool_calls_json);
        repo.insert(&mut assistant_msg)
            .expect("插入 assistant 消息失败");
        let mut tool_msg =
            ChatMessage::tool_result(sid, "call-1".to_string(), "total 2".to_string());
        repo.insert(&mut tool_msg).expect("插入 tool 消息失败");

        let history =
            AiChatPanel::build_agent_history_messages(&storage, Some(sid), 10, "当前输入");

        assert_eq!(
            history.len(),
            3,
            "应重建出 user + assistant + tool 三条消息"
        );

        // 普通文本消息不受影响
        assert_eq!(history[0].role, Role::User);
        assert_eq!(history[0].content_as_text(), "列出文件");
        assert!(history[0].tool_calls.is_none());

        // assistant 消息还原出结构化 tool_calls
        assert_eq!(history[1].role, Role::Assistant);
        let calls = history[1].tool_calls.as_ref().expect("应还原 tool_calls");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "call-1");
        assert_eq!(calls[0].function.name, "write_to_terminal");
        assert_eq!(calls[0].function.arguments, r#"{"command":"ls -la"}"#);

        // tool 结果消息还原 tool_call_id，且顺序在 assistant 之后
        assert_eq!(history[2].role, Role::Tool);
        assert_eq!(history[2].tool_call_id.as_deref(), Some("call-1"));
        assert_eq!(history[2].content_as_text(), "total 2");
    }
}
