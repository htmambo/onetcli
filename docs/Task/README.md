# 任务索引

- ✅ [2026-12-07 性能、安全与资源治理](Active/PROJECT_OPTIMIZATION_20261207_PLAN.md) — 本轮代码、独立复审与自动验证完成：Rust 1986项通过，server 26项、Web 16项通过；[交付报告与分批提交记录](Active/PROJECT_OPTIMIZATION_20261207_REPORT.md)。用户已授权七批提交及推送；保留 Active 跟踪生产签名配置、GUI／数据库实机采样和三平台安装验收。

## 活跃任务 (Active)

- [发布安全与性能优化实施计划](Active/PROJECT_OPTIMIZATION_FOLLOWUP_PLAN.md)
- 📋 [项目深度审计整改与优化实施计划](Active/PROJECT_AUDIT_REMEDIATION_PLAN.md) - 2026-12-06历史审计清单；2026-12-07增量实施与验收以本轮交付报告为准，旧勾选不代表现状。

## 已完成任务 (Archive)

### 2026-12
- ✅ [安全/性能/构建优化第一批（security-perf-batch1）](Archive/2026-12/SECURITY_PERF_BATCH1_PLAN.md) - 完成于 2026-12-08（10 个子任务全部完成：S-1 access/refresh token 分离 + DB 迁移、S-2 删除 ferrum-flow 死依赖、S-3 发布签名密钥警告、S-4p generate_key_verification_v1 cfg(test) 门控、S-5 @fastify/helmet 注册、P-2 PTY 通道泵线程桥接（REJECTED→APPROVED）、P-3 render 路径 clone 消除、P-7 AtomicU64 session counter、B-3 workspace 版本对齐、B-4 toolchain 记录回退原因；cargo build/test + npm test 32/32 通过；两轮外部 review APPROVED）

### 2026-11
- ✅ [第二轮性能优化：SFTP 上传流水线并发提升](Archive/2026-11/PERF_SFTP_UPLOAD_PIPELINE_ROUND2_PLAN.md) - 完成于 2026-11-24（核对依赖源码确认 russh-sftp 2.3.0 的 `File::write_all` 已内建写流水线：`write_nowait` + 按序 ack 队列，默认在途仅 8；本批通过 `SftpSession::new_with_config` 把 `max_concurrent_writes` 提升到 32（共享/独占两处会话创建），不自研写流水线、不改包大小与超时；单文件与目录上传同时受益；sftp 13 单测通过，`cargo check -p main` 通过，fmt 干净，改动行 clippy 零新增；外部评审因 API 429 配额未能执行；需真实服务器做吞吐回归；**未提交，待用户明确指令**）
- ✅ [第二轮性能优化：Redis Pub/Sub 消息消费合并通知](Archive/2026-11/PERF_REDIS_PUBSUB_BATCH_ROUND2_PLAN.md) - 完成于 2026-11-24（消费循环由「每条消息一次实体更新 + notify」改为先 `recv().await` 再 `try_recv()` 抽取同批已到达消息，最多 512 条/次，合并为一次 UI 更新；缓冲追加与裁剪抽成纯函数 `append_received_messages`，新增顺序/上限/空批次单测；redis_view 39 单测通过，`cargo check -p main` 通过，fmt 干净，改动文件 clippy 零新增；外部评审因 API 429 配额未能执行；GUI 手工回归与高频吞吐采样待补；**未提交，待用户明确指令**）
- ✅ [第二轮性能优化：布局保存去重生效（5s 防抖）](Archive/2026-11/PERF_LAYOUT_SAVE_DEDUPE_ROUND2_PLAN.md) - 完成于 2026-11-24（修复第三批发现：`schedule_save` 只 clone 未回写 `last_layout_state`，导致去重从未生效，每次 `LayoutChanged` 在 5s 后都完整序列化并写盘两份 JSON；现改为按值接收上回状态并返回本次派发的状态，`save_layout` 用外层 Task 持有防抖任务并在完成后回写，外层替换仍能重置计时；main 111 / one-core 246 单测通过，fmt 干净，改动行 clippy 零新增；外部评审因 API 429 配额未能执行；GUI 手工回归待补；**未提交，待用户明确指令**）
- ✅ [第二轮性能优化：启动期 PTY 探测与清理异步化](Archive/2026-11/PERF_PTY_PROBE_BG_ROUND2_PLAN.md) - 完成于 2026-11-23（连接恢复的 PTY 探测原本在 `render` 内同步执行：host 连接最多 3s 重试 + 每个本地终端 500ms 轮询，N 个终端最坏冻结 N×500ms；现改为首次触发时解析条目并在后台 `smol::unblock` 探测，结果存 `connection_restore_probed_items`，下一次 render 取走后再按原逻辑跳过或打开恢复对话框，迟到的结果在流程已清理时丢弃；跳过恢复的 `kill_detached_sessions` 同样改为后台 fire-and-forget，残留会话由既有 detached TTL 兜底；main 111 单测通过，fmt 干净，改动行 clippy 零新增；外部评审因 API 429 配额未能执行；GUI 手工回归待补；**未提交，待用户明确指令**）
- ✅ [第二轮性能优化：启动期主密钥恢复后台化](Archive/2026-11/PERF_MASTER_KEY_BG_ROUND2_PLAN.md) - 完成于 2026-11-23（`HomePage::new` 不再在 UI 线程同步执行 Keychain/DPAPI 读取 + Argon2id 派生，改为 `cx.spawn` + `smol::unblock` 后台恢复，完成后回主线程按「恢复成功 / 有验证文件但失败 / 首次使用」原三分支处理并加载连接；新增 `master_key_restore_pending`，恢复期间 `load_connections` 直接返回，避免被误判为已锁定而清空；会话恢复与密钥恢复两个完成顺序均补自动同步触发；main 111 / one-core 246 单测通过，`cargo check -p main` 通过，fmt 干净，改动行 clippy 零新增；外部评审因 API 429 配额未能执行；GUI 手工回归与冷启动采样待补；**未提交，待用户明确指令**）
- ✅ [第二轮性能优化：Redis Pub/Sub 消息列表虚拟化](Archive/2026-11/PERF_REDIS_PUBSUB_ROUND2_PLAN.md) - 完成于 2026-11-23（消息页签由「每帧为最多 1000 条消息全量建元素」改为 `uniform_list` 虚拟化，只渲染可见行，滚动与重绘成本不再随缓冲长度线性增长；新增按索引取行的越界保护；表头、空状态、缓冲上限与消息顺序不变；redis_view 38 单测通过，`cargo check -p main` 通过，fmt 干净，改动文件 clippy 零新增；外部评审因 API 429 配额未能执行；GUI 手工回归与帧时间采样待补；**未提交，待用户明确指令**）
- ✅ [第二轮性能优化：启动读取与状态持久化（单次解析 / 后台写盘）](Archive/2026-11/PERF_STARTUP_PERSIST_ROUND2_PLAN.md) - 完成于 2026-11-23（启动期 `tab_state.json` 由读两次改为一次解析，快照在 strip 前用同一份状态生成，解析失败回退仅用连接恢复文件；`save_tab_state` 拆为 payload 构建 + 原子 tmp+rename 写盘，新增 `spawn_save_tab_state` 把序列化与 IO 下沉后台，5s 防抖与 30s 恢复循环共用 `AtomicU64` 序号 + `WRITE_LOCK` 保证“旧不盖新”，写失败不推进序号；退出 `Allow` 路径同步 flush，`ForceClose` 不 flush 并在确认关闭时挂起后台保存（`suspend_tab_state_saves`），取消/强制关闭失败恢复；`restore_payload_from_tab_data` 改借用 `&Value` 反序列化消除每 tab 深拷贝；外部评审 Round 1 NOT APPROVED 5 项，其中高危 2 项（Windows 先删后 rename、ForceClose 期间后台空状态覆盖快照）与中危 1 项（分配序早退导致丢最近编辑）已修复，Round 2 复审因 API 配额 429 未能执行；one-core 246 / main 111 通过，fmt 干净，改动行 clippy 零新增；**未提交，待用户明确指令**）
- ✅ [第二轮性能优化：UI 帧时间与结果数据所有权（Mongo 树 / Redis 计数 / DB 结果）](Archive/2026-11/PERF_UI_DATA_ROUND2_PLAN.md) - 完成于 2026-11-23（Mongo 树每个可见行不再深克隆整棵 `children` 子树，只提取 name/node_type；Redis 键数由“每帧每可见行子树 DFS”改为 `rebuild_flat_entries` 同趟一次性重算，计数与结构同源；DB 表格结果行改用 `into_iter()` 移动单元格，`update_data` 去掉一次整表克隆，rowid 列语义保持不变；db_view 323 / mongodb_view 16 / redis_view 38 通过，fmt 干净，改动行 clippy 零新增；GUI 手工回归待补；**未提交，待用户明确指令**）
- ✅ [第二轮性能优化：低风险速赢批次（缓存清理 / 密钥指纹 / 热键 / CWD / CI）](Archive/2026-11/PERF_QUICKWIN_ROUND2_PLAN.md) - 完成于 2026-11-23（磁盘缓存清理任务 `.detach()` 修复——此前 `let _ =` 导致清理循环从未运行；`machine_id()` 只缓存成功值，消除 macOS 每次解密 fork `ioreg`；热键 100ms 前台轮询改 futures channel 事件驱动；终端 CWD 系统读取 300ms TTL 缓存，消除渲染路径每帧 `read_to_string`/`readlink`；CI 删除被 `cargo test --all` 覆盖的重复测试；新增清理逻辑与缓存边界 2 个单测；db 418 / terminal 99 / one-core 245 / main 110 通过，fmt 干净，改动行 clippy 零新增；**未提交，待用户明确指令**）
- ✅ [全项目性能优化（UI 线程阻塞 / 每帧开销 / 数据放大 / 工程效率）](Archive/2026-11/PERFORMANCE_OPTIMIZATION_PLAN.md) - 完成于 2026-11-21（三批共 23+ 子任务：P0 OAuth 回调非阻塞 + `derive_key_v3` 缓存 + 本地存储访问后台化 + markdown 解析锁争用；P1 Redis 明细虚拟化与筛选缓存 + DB 树借用读取 + 终端 `selection_text` 懒化 + 表格每帧克隆三处清理 + 首页连接卡片缓存；P2 表行数 `COUNT(*)` 缓存 + `rollback_if_active` 收敛 + 网格搜索防抖 + Redis 键树 O(N) 化 + SQL 结果面板轻量投影 + `chat_messages` 复合索引与 `LIMIT` 下推 + `apply_table_changes` 单事务 + SQLite 驱动补齐 `ExecOptions.transactional`；工程效率：CI clippy 差异作用域门禁 `scripts/check_clippy_diff.py`；外部评审 Round 1 提出 P0×3/P1×5/P2×6/P3×6，其中 9 项属实已修、7 项判定误报；4 项经评审延后并记录理由；db 417 / db_view 323 / one-core 245 / terminal_view 221 / main 219 / redis_view 112 / gpui-component 38 单测全绿，`cargo fmt --check` 干净，改动行 clippy 零新增告警；**未提交，待用户明确指令**）
- ✅ [Linux 弹窗显式父窗口（修复启动期「恢复连接」弹窗被主窗口覆盖）](Archive/2026-11/LINUX_DIALOG_PARENT_WINDOW_PLAN.md) - 完成于 2026-11-20（根因：Linux 平台 Dialog 父窗口从「键盘焦点窗口」隐式推断，应用启动期主窗口尚无焦点 → parent 为 None → Wayland 不设 `xdg_toplevel.set_parent`、X11 不设 `WM_TRANSIENT_FOR`，弹窗退化为独立顶层窗口；方案 A：GPUI 新增 `WindowOptions/WindowParams.parent_window`，X11/Wayland 优先按句柄反查父窗口、查不到回退焦点推断，应用侧 `popup_window/options.rs` 显式填父窗口；实机 KWin 验证弹窗 `modal=true` 且 `transientFor` 指向主窗口；one-core 236 单测通过、clippy 无新增告警）
- ✅ [SFTP 下载保留远程时间戳](Archive/2026-11/SFTP_PRESERVE_TIMESTAMPS_PLAN.md) - 完成于 2026-11-12（新增 `file_times.rs`：`RemoteTimes` 转换 + `apply_to_path`（失败仅 warn）+ `apply_dir_times`（全部子项写完后按深度倒序）；`FileEntry` 增加 `atime: Option<SystemTime>`；单文件 serial/流水线与递归目录下载在 `flush` + `sync_all` 后恢复 mtime/atime；`filetime` 提升为直接依赖（Windows 目录句柄需要 `FILE_FLAG_BACKUP_SEMANTICS`）；创建时间不在 SFTP v3 协议内，明确不保留；13 个单测通过；三轮外部评审 APPROVED；用户实测下载文件 mtime 与远程一致）

### 2026-09
- ✅ [LLM 提供商云同步接入](Archive/2026-09/LLM_PROVIDER_SYNC_PLAN.md) - 归档于 2026-09-20（审计确认 §10 全部 10 步已落地：llm_providers 三同步列 + `SyncableItem for ProviderConfig` + repository 云同步方法（含 pending_cloud_deletions 墓碑）+ `data_type::LLM_PROVIDER` + service upload/decrypt + `LlmProviderSyncType` handler 注册 engine.rs:98 + 可选 Web 端 syncItemType.ts/syncPayloadTable.ts 均已支持）
- ✅ [修复 Round 01：安全 & 性能 16 项](Archive/2026-09/FIX_ROUND_01_PLAN.md) - 完成于 2026-09-20（A1 SSH 私钥字段级加密（方案 A 推迟自动迁移）+ A2/A3 文件权限 0600 + B1 MySQL NO_BACKSLASH_ESCAPES + B2 过滤器列名加引号（IdentifierQuote）+ B3 SSH 首次连接 TOFU 确认（哨兵 + 暂存表 + 覆盖层按钮）+ B4 IPC 密码 env 通路收敛（双重闸门，随后随子系统整体移除）+ B5 SFTP 路径越界校验 + B6 TLS 风险提示 + P1-P6 性能项；分支 `fix/round-01-security-and-perf`，commit `73b03a6e` → `c8eb6a8c`；遗留：A1 迁移函数接入窗口期约 2026-11 中旬）
- ✅ [彻底移除外部数据库驱动子系统](Archive/2026-09/REMOVE_EXTERNAL_DB_DRIVERS_PLAN.md) - 完成于 2026-09-20（方案 A：保留 `DatabaseType::External` 变体兜底存量数据，能力全移除；删 `crates/db/src/ipc/` 4219 行 + 3 个依赖；编辑/复制拦截 + 列表"已停止支持"提示；排除 database_view_plugin 两个 `.expect` panic 炸弹；顺带修复 7 个既有红灯测试；分支 `refactor/remove-external-db-drivers`，commit `f21b6cfd` → `1a157c09`；用户实测 MySQL/MongoDB 正常）
- ✅ [数据库 import/export session 生命周期泄漏修复](Archive/2026-09/SESSION_LEAK_FIX_PLAN.md) - 完成于 2026-09-13（SessionGuard RAII + Drop best-effort close；7 阶段全部完成：P0-1 panic/cancel 兜底 / P0-2 决策单源 / P0-3 事务回滚 / P1-4 共享分类函数 / P1-5 幂等保护 / P1-4 裸 API 私有化 / P2-4 5 类生命周期测试 + 多线程并发 + rollback 追踪；3 个 commit `51ba141f` + `fc465b69` + `556bfd1c`；外部评审 Round 6 + Round 11 verdict=APPROVED；454 db crate 测试通过；0 新增 clippy 警告；session 生命周期问题 P0-1/P0-2 全修复 + 脏复用防护 + cancel/panic 兜底 + 事务回滚）
- ✅ [rust_i18n 全量补全](Archive/2026-09/RUST_I18N_COMPLETION_PLAN.md) - 完成于 2026-09-20（Task 1-16 全部完成；新增约 300+ i18n key，覆盖 11 个 crate 的 locales yml；迁移口径：UI 文案/错误消息/warn-error 日志；跳过 expect/panic 文案、测试代码、debug/info 日志、LLM prompt/协议字段；终扫残留 261 处均为有意跳过并分类说明；`cargo check --workspace` 通过；main 105/105 + terminal_view 221/221 + one-core 236/236 + terminal 97/97 + db 404/404 + db_view 313/313 + gpui-component 36/36 均通过；经验沉淀到 AGENTS.md"已验证经验"首条）
- ✅ [数据库 session 生命周期 follow-up 改进](Archive/2026-09/SESSION_LEAK_FIX_FOLLOWUP_PLAN.md) - 完成于 2026-09-13（6 轮外部评审迭代 Round 15-20 + Round 21-29 follow-up：perform_release 提取 → ReleaseIntent 合并 → 接线测试矩阵 → 字面量规格 → RfR 永久塌缩文档化 → Drop 入口统一 + 等价特征测试 + DbError::code wire 错误码 + 取消安全修复 + release_fn seam 端到端 Err 测试 + verify_failure_count metric + Drop panic guard；13 个 commit `5d6eabe7` → `a2a3e0ae` → `dd2e35fb` → `b758ad29` → `257a7e87` → `869e1479` → `d5130f75` → `c9748c37` → `7158209b` → `cf286dba` → `436a969b` → `165b9ac7` → `b753758a`；45/45 manager 测试通过 + 三层守卫（编译穷尽 + 运行规格 + 显式不变量）+ DbError 机器可读错误码 + 取消安全（Round 17 P3-5 backlog 关闭）+ cfg(test) mock seam 端到端 Err 测试 + Drop panic guard 防 abort 升级；方案 B（override 视为最新意图）钉死 + RfR 永久塌缩为 Close 设计依据文档化 + Drop ≡ Finish 等价性测试钉死 + Drop 双重 panic 安全不变式文档化）

### 2026-09
- ✅ [dump_sql 上下文菜单扁平化为 3 个独立 Item](Archive/2026-09/SUBMENU_FLATTEN_PLAN.md) - 完成于 2026-09-13，**同日被 `194d5f3d` 撤销**（Submenu hover 根因修复后恢复合并 Submenu；扁平化仅作为过渡妥协方案存在过）
- ✅ [数据库 import/export tokio reactor panic 修复](Archive/2026-09/DB_IMPORT_EXPORT_TOKIO_REACTOR_PANIC_PLAN.md) - 完成于 2026-09-13（修复 MySQL/SQLite 表右键"导出 SQL / 导出表 / 导入表"在 GPUI BackgroundExecutor 上 `tokio::spawn_blocking` 找不到 reactor 的 panic：export_data_with_progress_sync / import_data_with_progress_sync 加 cx: &mut AsyncApp 参数、内部用 Tokio::spawn_result 包裹；3 个调用方从 cx.background_spawn 改为 cx.spawn(async move |cx| { ... })；用户实测 MySQL 转储结构和数据可正常完成导出）
- ✅ [Submenu hover 展开 PopupMenu 框架层修复](Archive/2026-09/SUBMENU_HOVER_POSITION_PLAN.md) - 完成于 2026-09-13（实际根因并非架构限制：父 PopupMenu 的 `popover_style()` 内置 `overflow_hidden` 把 anchored 子菜单裁到父 bounds 内；commit `194d5f3d` 将 popover_style 替换为手写 bg/border/shadow/rounded + 偏移改走 `anchored().offset()`，并**撤销了 4b345b5f 的 dump_sql 扁平化**恢复 Submenu；用户实测 MySQL 转储子菜单 hover 展开 + 子项点击正常。原"方案 A/B/C"架构改造证明不必要。2026-09-20 追加修复 scrollable 残留：子菜单改挂根容器渲染 + on_prepaint 实测 bounds 定位，逃逸 `overflow_y_scroll` content mask）
- ✅ [AI 输入框上下箭头历史记录](Archive/2026-09/INPUT_HISTORY_PLAN.md) - 完成于 2026-09-05（提交 `09e8f125` + `d45361fe`：InputHistory 公共状态机 + 三宿主接入；36/36 单测通过；SSH 终端启动 panic 在修复 `cx.on_action` 误用后解决）
- ✅ [AI 输入框历史记录方向 + 浏览语义重构](Archive/2026-09/INPUT_HISTORY_DIRECTION_REWORK_PLAN.md) - 完成于 2026-09-05（按用户需求 ↑/↓ 方向反转；新增 apply_pending_edit 临时副本落定 + can_submit_in_browse 空提交拦截 + escape ESC 复位 + 异步全局历史加载（AiChatPanel 路径）；外部评审 Round 2/4 反馈的 P1-1 ESC 三重守卫已修复；36/36 单测通过；用户实测 SSH terminal AI 助手跨会话历史可见）
- ✅ [AI 助手 Thinking 可折叠面板](Archive/2026-09/THINKING_PANEL_PLAN.md) - 完成于 2026-09-05（新增 crates/core/src/ai_chat/thinking.rs：split_thinking_blocks 解析函数 + ThinkingPanel 可折叠组件；折叠态 60px + flex column + justify_end 让最新思考贴底；集成到 render_assistant_content；markdown.rs 把 cfg!(debug_assertions) warn 降级为 trace；10/10 thinking 单测通过；External Review MCP Round 5 verdict=APPROVED；解决日志中持续刷屏的 `unsupported inline html tag` 警告）

### 2026-08
- ✅ [script/install-linux.sh 适配 Deepin 25 + 补齐 X11 dev 库](Archive/2026-08/INSTALL_LINUX_SH_DEEPIN_DEV_FIX_PLAN.md) - 完成于 2026-08-29（单文件 3 处改动：apt 分支扩为 `ubuntu|debian|linuxmint|pop|deepin|uos|pureos|kali|tails|raspbian|parrot|zorin|elementary|mx|neon`；apt 列表新增 `libxcb1-dev libxkbcommon-dev`；openSUSE 列表新增 `libxkbcommon-devel`；外部评审 Round 2/5 verdict=APPROVED；用户授权 commit 后归档）
- ✅ [AI 终端操作员：多 AI 并发隔离、工具上下文持久化与当前终端语义修复](Archive/2026-08/AI_TERMINAL_OPERATOR_MULTI_AI_FIX.md) - 完成于 2026-08-25（3 commits：`dd6d0ea7` 修 tokio reactor panic + 持久化工具调用中间态；`f91afb66` db_view fmt；`a908ca6d` prompt/schema 改以 host_terminal_id 为当前终端缺省；用户实测三终端并发 + 各自侧栏 AI 助手回复/运行正常）
- ✅ [AI 终端操作员假性终结修复 + read_terminal_output since_last_write](Archive/2026-08/PREMATURE_TERMINATION_DIAGNOSIS.md) - 完成于 2026-08-21（commit message 草稿：[Archive/2026-08/COMMIT_MESSAGE_REMINDER.md](COMMIT_MESSAGE_REMINDER.md)；用户截图复现"继续" 中断；方案 B+D 落地：13 行完成判定矩阵（Length 追加截断提示 / ContentFilter fail-fast / Null 归一化 / Unknown 兜底 + 6 结构化埋点）；effective_max_reminders 钳制；`since_last_write: bool` 参数默认 true（按 terminal_id 跟踪 last_write_lines）；39 单元测试通过；fmt/clippy clean）
- ✅ [终端"自定义高亮"性能优化](Archive/2026-08/TERMINAL_CUSTOM_HIGHLIGHT_PERF_PLAN.md) - 完成于 2026-08-12（4 commits：`b145afce refactor` 抽离 decoration 数据通路与 damage 预解析；`18d54dc4 perf` 解除全量重建钳制，启用脏行增量渲染；`555cb89a perf` char_offset_map 替代 chars().count()；`f49bc012 test` doctest + 单测）

### 2026-07
- ✅ [SSH GEX 最小组尺寸兼容修复](Archive/2026-07/SSH_GEX_MIN_GROUP_SIZE_PLAN.md) - 完成于 2026-07-01（`dca6b674`；RusshClient::connect 统一走 build_client_config；russh 0.60.3 默认 3072 → 2048，修复 4 次 "DH prime size (2048 bits) not within requested range" 后 KexInit 失败）

### 2026-06
- ✅ [终端/SSH ⌘+Click / Win+Click 打开链接失效修复（按平台切换修饰键）](Archive/2026-06/TERMINAL_OPEN_LINK_MODIFIER_PLAN.md) - 完成于 2026-06-15（macOS 仍用 ⌘；Linux/Windows 改为 Ctrl + click；Manjaro 实测通过）
- ✅ [P1 拆分 setting_tab.rs (4455 行 → 2309 行，−49.3%)](Archive/2026-06/SETTING_TAB_SPLIT_PLAN.md) - 完成于 2026-06-15（14 子轮，新增 13 个子模块 2466 行）
- ✅ [旧版激活热键 ctrl+space 自动迁移与 toast 提示](Archive/2026-06/HOTKEY_LEGACY_MIGRATION_PLAN.md) - 完成于 2026-06-10
- ✅ [P2 经验沉淀硬化：RoundedPopup 助手 + bundle-macos codesign](Archive/2026-06/POPUP_CODESIGN_HARDENING_PLAN.md) - 完成于 2026-06-08 (fullauto: popup-codesign)
- ✅ [LLM 提供商云同步问题域归并与回归测试强化](Archive/2026-06/LLM_PROVIDER_SYNC_HARDENING_PLAN.md) - 完成于 2026-06-08
- ✅ [macOS 应用图标内边距优化与白边修复](Archive/2026-06/MACOS_APP_ICON_PADDING_PLAN.md) - 完成于 2026-06-02

### 2026-05
- ✅ [全局性能优化](Archive/2026-05/PERFORMANCE_OPTIMIZATION_PLAN.md) - 完成于 2026-05-21

### 2026-04
- ✅ [UI 主题系统重构](Archive/2026-04/THEME_SYSTEM_REFACTOR_PLAN.md) - 完成于 2026-04-21

---

## 任务创建规范

新任务文档创建在 `docs/Task/Active/`，文件名格式：`TASK_NAME_PLAN.md`

完成后归档到 `docs/Task/Archive/YYYY-MM/` 并更新本索引。

