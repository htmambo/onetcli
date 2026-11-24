# 第二轮性能优化：启动期 PTY 探测与清理异步化

**Status**: ✅ Completed (completion: 2026-11-23)
**Created**: 2026-11-23
**Creator**: Claude Code
**Branch**: refactor/remove-external-db-drivers

## 1. 目标与背景

启动恢复连接时，`HomePage` 的 `render` 会调用 `maybe_prompt_connection_restore`，其中同步执行 `crate::connection_restore::probe_pty_sessions`：

- `LocalPtyClient::connect()` 内部 `connect_with_retry` 最多阻塞 3s；
- 对每个本地终端会话逐个发 `Query`，每条 `recv_event` 以 10ms 轮询最多等待 500ms；
- 全部发生在 UI 线程的渲染过程中，N 个恢复终端最坏可冻结 N × 500ms（叠加连接超时）。

另有 `kill_skipped_pty_sessions` 在跳过/恢复对话框操作时同步调用 `terminal::kill_detached_sessions`，同样可能在 `connect_with_retry` 上阻塞最多 3s。

本批次把这两条路径移到后台线程，UI 线程只负责收集结果与打开对话框。

## 2. 范围

- `main/src/home_tab.rs`
  - 新增字段：
    - `connection_restore_probe_pending: bool`：探测进行中，防止重复派发。
    - `connection_restore_probed_items: Option<Vec<ResolvedConnectionRestoreItem>>`：后台探测结果，等下一次 `render` 拿到 `window` 后打开对话框。
  - `maybe_prompt_connection_restore`：
    - 若已有探测结果：置 `connection_restore_prompt_opened = true`，在 `window.defer` 中按「空条目 → 跳过恢复」「非空 → 打开恢复对话框」处理（与原流程一致）。
    - 否则若未在探测中：解析条目后在 `cx.spawn` + `smol::unblock` 中执行 `probe_pty_sessions`，完成后回到 UI 线程存结果并 `cx.notify()`。
  - `kill_skipped_pty_sessions`：改为接收 `cx: &App`，把 `terminal::kill_detached_sessions` 放到 `background_executor().spawn` + `smol::unblock`，调用方 `.detach()`。
  - `clear_connection_restore_state`：重置新增的两个字段。
- 不改探测协议、超时值、恢复对话框交互与条目解析逻辑。

## 3. 明确不做

- 不改 `LocalPtyClient::recv_event` 的轮询实现与 500ms 超时（终端 crate 内部）。
- 不改 `kill_detached_sessions` 的同步实现，只在应用侧改为后台调用。
- 不改恢复对话框的 UI 与选择语义。

## 4. 子任务与状态

- [x] 4.1 PTY 探测后台化（render 只消费结果）
- [x] 4.2 跳过恢复的会话清理后台化
- [x] 4.3 验证与归档

## 5. 验收标准

- `cargo check -p main` 通过，无新增 warning。
- `cargo test -p main` 通过。
- `cargo fmt --check` 干净；改动行 clippy 零新增。
- 走查确认：`render` 路径不再调用任何会阻塞 10ms 以上的 PTY 调用；探测结果为空与非空两种分支行为与原实现一致；探测期间不会重复解析/重复弹窗。

## 6. 风险与缓解

| 风险 | 缓解 |
|---|---|
| 后台探测返回时主窗口已关闭/实体已释放 | `this.update` 返回 `Result`，失败直接忽略 |
| 探测期间用户操作改变连接/工作区 | 条目在派发前解析，与原来 render 时刻一致；差异窗口 ≤ 探测时长 |
| 结果就绪后重复打开对话框 | 取走结果时置 `connection_restore_prompt_opened = true`，与原有防重语义一致 |
| 清理请求异步化后时序变化 | 请求体只含 session_id，已与会话生命周期解耦；失败仍被忽略（原实现同样忽略） |
| `ResolvedConnectionRestoreItem` 非 `Send` | 全部为 owned 数据（String/数值/Option），编译期校验；若失败则改为仅传 id 列表 |

## 7. 实施顺序

4.1 → 4.2 → 4.3。

## 8. 验证结果

- `cargo fmt --check`：通过。
- `cargo check -p main`：通过（`ResolvedConnectionRestoreItem` 为 `Send`，可直接移入 `smol::unblock`）。
- `cargo test -p main`：111 通过 / 0 失败。
- `cargo clippy -p main --all-targets`：改动行零新增告警。
- `git diff --check`：干净。
- 实现要点：`maybe_prompt_connection_restore` 在首次触发时解析条目并派发后台探测，结果存 `connection_restore_probed_items`，下一次 `render` 取走后按「空 → 跳过恢复 / 非空 → 打开对话框」走原流程；迟到的结果在恢复状态已清理时丢弃；`kill_skipped_pty_sessions` 改为后台 `smol::unblock` 调用。
- 未做：GUI 手工回归（启动时带本地终端快照、跳过恢复、恢复部分会话）；实际首帧耗时采样。

## 9. 外部评审

`mcp__coding-bridge__review_plan` 返回 `API HTTP 429: Token Plan Person monthly quota limit exceeded`，**本批次未取得外部评审**；`review_code` 同样受配额限制。仅经本地静态检查与测试验证。

## 10. 已知取舍

- 恢复对话框出现的时刻取决于后台探测完成时间（总耗时与原同步探测相同，但 UI 不再冻结）。
- 探测期间用户的操作不会被纳入条目解析（与原实现一样，条目在探测开始时解析）。
- 跳过恢复时的 PTY 清理改为 fire-and-forget，进程若在请求发出前退出，残留会话由既有 detached TTL 清理兜底。
