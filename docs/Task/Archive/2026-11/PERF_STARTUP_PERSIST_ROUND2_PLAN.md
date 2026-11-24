# 第二轮性能优化：启动读取与状态持久化（单次解析 / 后台写盘）

**Status**: ✅ Completed (completion: 2026-11-23)
**Created**: 2026-11-23
**Creator**: Claude Code
**Branch**: refactor/remove-external-db-drivers

## 1. 目标与背景

审计与外部评审确认两处问题：

- 冷启动把可能数 MB 的 `tab_state.json` 完整读取并反序列化**两次**（`main/src/omnihub_app/tab_restore.rs:12` 与 `main/src/connection_restore.rs:58`）。
- `save_tab_state` 在主线程做**两次 pretty 序列化 + 两次写盘**（`crates/core/src/tab_persistence.rs:22-29`）；5s 防抖保存与 30s 后台恢复快照都走它。

本批次收敛这两条路径，不改持久化文件格式与恢复语义。

## 2. 范围

### 2.1 启动期单次解析

- `main/src/omnihub_app/tab_restore.rs`：返回 `StartupTabRestore { active_index, pending_snapshot }`；在 `strip_restorable_tabs_from_tab_state` 之前用已解析的 state 生成待恢复快照。
- `main/src/connection_restore.rs`：新增 `pending_snapshot_from_tab_state(&TabContainerState)`；把合并逻辑抽成 `merge_snapshot_items`；删除已无调用方的 `load_pending_connection_restore_snapshot`。
- `main/src/omnihub_app/mod.rs`：从一次调用同时取得 `saved_active_index` 与 `pending_snapshot`，传给 `HomePage::new`。
- `main/src/home_tab.rs`：`HomePage::new` 增加 `pending_snapshot` 参数；原 `pending_connection_restore_snapshot(settings)` 改为只做开关闸门（关闭时清文件并返回 None）。
- 顺带：`crates/core/src/connection_restore.rs` 的 `restore_payload_from_tab_data` 由 `serde_json::from_value(data.clone())` 改为借用 `&Value` 反序列化（serde_json 已实现 `Deserializer for &Value`），消除每个 tab 对 `buffer_content` 的一次深拷贝——该函数在启动快照与每次保存快照时都会执行。

### 2.2 状态写入后台化

- `crates/core/src/connection_restore.rs`：新增 `connection_restore_path()` 与 `serialize_connection_restore_snapshot()`；`save_connection_restore_snapshot_to_path` 复用序列化结果。
- `crates/core/src/tab_persistence.rs`：
  - 拆出 `TabStatePayload { tab_path, tab_json, restore_path, restore_json, generation }`、`build_tab_state_payload`、`write_tab_state_payload`。
  - 两份文件共用同一份序列化产物（不再分别 `to_string_pretty` 两次）。
  - `spawn_save_tab_state(state, cx) -> Task<()>`：在后台执行 `smol::unblock(序列化 + 写盘)`。
  - 顺序保护：`AtomicU64` 生成序号，写锁内若序号小于已写入序号则跳过，避免后台任务乱序用旧状态覆盖新状态。
  - 同步 `save_tab_state` 保留（测试与非 UI 调用方），走同一 payload 构建/写盘。
- `main/src/omnihub_app/mod.rs`：
  - `schedule_save` 内部改为 `spawn_save_tab_state(current_state, cx).detach()`。
  - 30s 恢复快照改为把 `Arc<TabContainerState>` 交给后台保存；`last_background_recovery_state` 改为 `Option<Arc<TabContainerState>>` 以避免为保存再克隆一份。

## 3. 明确不做

- 主密钥恢复后台化、render 内 PTY 探测异步化（涉及启动布局与弹窗时序，单独批次）。
- 连接快照的写失败重试语义（保持“失败记日志，下次状态变化再写”）。
- 持久化文件格式（tab_state.json / connection_restore_state.json）不变。

## 4. 子任务与状态

- [x] 4.1 启动期单次解析（main 四个文件）
- [x] 4.2 写盘后台化与顺序保护（core 两个文件 + main）
- [x] 4.3 验证与归档

## 5. 验收标准

- `cargo check -p main -p one-core` 通过，无新增 warning。
- `cargo test -p one-core -p main` 通过；`crates/core` 既有「保存标签状态时同步写入连接恢复快照」用例保持通过。
- 新增用例：payload 生成的 tab JSON 与快照 JSON 可被重新解析；generation 旧值不覆盖新值。
- `cargo fmt --check` 干净；改动行无新增 clippy 告警。

## 6. 风险与缓解

| 风险 | 缓解 |
|---|---|
| 后台写入乱序覆盖新状态 | AtomicU64 序号 + 写锁内比较，旧序号直接跳过 |
| 写入失败后 `last_background_recovery_state` 已更新导致不再重试 | 记录日志；下一次状态变化仍会写。恢复快照本身有 5s 路径兜底 |
| `Arc<TabContainerState>` 引入额外共享，状态被并发读取 | 状态只读交给序列化；`Arc` 不暴露可变访问 |
| `smol::unblock` 无运行时 | 与 `db` 缓存清理相同的既有用法（`background_executor().spawn` + `smol::unblock`） |
| 启动快照时序变化（提前到 tabs 加载前） | 快照只依赖已解析 state 与现有快照文件，不依赖 tab 容器加载结果 |

## 7. 实施顺序

4.1 → 4.2 → 4.3。

## 8. 外部评审的硬门槛与落实

- **R1 退出丢写**：`close_guard` 的 `Allow` 路径新增同步 `flush_tab_state`；`ForceClose` 刻意不 flush——它发生在强制关闭标签之后，容器已无恢复标签，再 dump 会覆盖 Prompt 阶段保存的快照。
- **R2 后台线程安全**：确认 `TabContainerState` 为纯 DTO（`SharedString`/`String`/`HashMap`/`Value`），不含 `Entity`/`Rc`/内部可变句柄。
- **R3 generation 原子性**：序号在 spawn 时（主线程）分配；比较、两份文件写入、更新已写序号全部在同一个 `Mutex` 临界区内；5s 与 30s 两个写入方共用同一组 static；写失败不推进序号并在日志中体现。
- **R4 错误路径**：`tab_state.json` 解析失败时，启动分支回退为“仅用连接恢复文件”构建快照，与原 `HomePage` 行为一致。
- **R5 合并语义**：合并代码从旧函数原样迁移，并新增纯函数单测钉住“持久化条目优先、新 id 追加”。
- **R6 调用点**：全仓确认 `HomePage::new` 仅启动时一处调用。
- **R7 迟到写复活快照**：启动期短时间内的 5s 保存会基于“已剥离可恢复标签”的容器状态生成空快照并删除文件，与旧同步路径行为一致；Prompt 使用内存快照，不受影响。
- **R8 Arc**：`dump` 本身生成新状态，`Arc::new` 只是移动包装，不再额外深拷贝。
- **R9 锁纪律**：`Mutex` 只在 `smol::unblock` 闭包内获取，不跨 await；所有 IO 返回 `Result`，不 panic。

## 9. 验证结果

- `cargo fmt --check`：通过。
- `cargo test -p one-core -p main`：one-core 246 通过 / 0 失败；main 111 通过 / 0 失败；doc tests 0 失败。
- 新增用例：`旧写序号被视为过期`（`is_stale_write` 边界）、`merge_keeps_persisted_items_and_appends_new_ones`（合并语义）；既有 `保存标签状态时同步写入连接恢复快照` 增加 `tab_state.json` 完整往返断言。
- `cargo clippy -p one-core -p main --all-targets`：改动文件零新增告警（`main/src/home_tab.rs` 的告警全部位于测试模块 4681 行以后；`main/src/omnihub_app/mod.rs` 两处为既有代码：`init` 的 HTTP 客户端 `expect` 与 `render_connection_stats` 参数个数）。
- `git diff --check`：干净。
- 行为差异核对：`load_startup_tabs_without_connection_restore` 在 strip 后标签为空时由 `Ok(0)` 改为返回原始 `active_index`；下游 `set_active_index` 有 `index < self.tabs.len()` 越界保护，空列表下同为 no-op，无回归。
- 未做：GUI 手工回归；改动前后性能采样（仓库暂无 benchmark 设施）。

## 10. 发现但未纳入本批次

- `schedule_save` 的 `last_layout_state` 参数只被 clone，从未写回，因此「状态未变化则跳过保存」的去重实际不生效；修正需要在 `OmniHubApp` 侧回写状态。与本次写盘后台化正交，留作后续批次。
- `write_file_atomic` 在 rename 失败时可能残留 `*.tmp`；属异常路径，暂不清理（下次同序号写入会覆盖同名 tmp）。
- 正常退出的 `Allow` 路径会出现两次同步保存：`close_guard` 的 flush 与既有 `cx.on_app_quit` 回调各一次（后者在标签非空时仍会保存）。两次都走带序号的写锁路径，最后一次为准；代价是退出时多一次 MB 级序列化，换取「仅关窗口、不触发 quit 回调」的路径也能落盘。后续可让两处共享去重。

## 11. 外部评审与处置（Round 1 / Round 2）

`mcp__coding-bridge__review_code` Round 1 结论：NOT APPROVED，提出 5 项。逐条核实后的处置：

1. **【高】Windows 先删目标再 rename**：属实。Rust `std::fs::rename` 在 Windows 上走 `MoveFileExW(MOVEFILE_REPLACE_EXISTING)`，本可覆盖；已删除 `#[cfg(target_os = "windows")]` 块，并在写/rename 失败时 best-effort 删除 tmp。
2. **【高】Prompt→ForceClose 期间后台写者覆盖快照**：属实。强制关闭后容器为空，5s/30s 写者会把空状态写盘并删除恢复文件。新增 `suspend_tab_state_saves()` / `resume_tab_state_saves()`：对话框确认时挂起，取消或强制关闭失败时恢复；`spawn_save_tab_state` 与 `save_background_recovery_state` 在挂起时跳过。
3. **【中】按分配序号早退**：属实。新请求可能失败或被取消，导致旧请求被跳过、最近编辑丢失。已删除早退，只在写锁内按 `WRITTEN_SEQUENCE` 判断过期。
4. **【中低】双文件非事务**：既有窗口，合并语义按 R5 保持不变。写入顺序改为「先恢复快照、后 tab_state」，崩溃时快照至少来自同一次 dump 的新状态；并集语义可能混入旧版本条目，记为已知取舍。
5. **【低】孤儿 tmp**：失败分支已 best-effort 清理；崩溃残留不主动清扫，记入遗留。

Round 2（修复后复审）请求返回 `API HTTP 429: Token Plan Person monthly quota limit exceeded`，**未能取得复审结论**；以上修复仅经本地静态检查与测试验证，未取得外部 APPROVED。

修复后本地验证：`cargo fmt --check` 通过；`cargo test -p one-core -p main` → one-core 246 / main 111 通过；改动文件 clippy 零新增（同上）；`git diff --check` 干净。
