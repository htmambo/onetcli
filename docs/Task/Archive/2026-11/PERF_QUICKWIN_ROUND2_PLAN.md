# 第二轮性能优化：低风险速赢批次（缓存清理 / 密钥指纹 / 热键 / CWD / 构建）

**Status**: ✅ Completed (completion: 2026-11-23)，自动化验证通过，未提交 commit
**Created**: 2026-11-23
**Creator**: Claude Code
**Branch**: refactor/remove-external-db-drivers

## 1. 目标与背景

2026-11-23 完成全仓只读性能审计（见对话结论），确认了一批“改动小、收益确定、风险低”的问题。本批次先落地 5 项，作为后续高风险专项（DB 会话池化、表格/列表虚拟化、SFTP 上传流水线、AI 流式协议）的前置。

审计同时指出“项目没有性能基准与 profiling 入口”。度量基建不在本批次范围内，另立任务。

## 2. 范围

本批次只包含以下 5 项，每项独立、可单独回滚：

1. **磁盘缓存清理任务从未运行（功能缺陷）**
   证据：`main/src/omnihub_app/mod.rs:198` 使用 `let _ = cache.start_cleanup_task(cx)`；GPUI `Task` 在 drop 时立即取消（`vendor/zed/crates/gpui/src/executor.rs:39`）。
   改动：改为 `.detach()`。
   影响：节点/元数据缓存目录恢复按 5 分钟周期清理过期文件。

2. **机器指纹每次解密都 fork `ioreg`（macOS）**
   证据：`crates/core/src/key_storage.rs:113-172` 的 `machine_id()` 无缓存，`machine_fingerprint()` 在每次 `derive_encryption_key()` 时调用，而后者位于每次 `KeyStorage::load()` 路径。
   改动：用 `OnceLock<String>` 进程内缓存 `machine_id()` 的**成功**结果（`None` 不缓存，瞬时失败仍会重试），并拆出纯函数 `read_machine_id()` 便于测试。
   说明：只缓存系统机器 ID，不缓存 salt 文件内容，避免影响既有测试对 HOME 的切换。

3. **系统热键 100ms 前台轮询**
   证据：`main/src/app_init.rs:68,279-307` 每 100ms `timer().await` + `try_recv`。
   改动：改用 `tokio::sync::mpsc::unbounded_channel`，在前台任务中 `recv().await` 阻塞等待；OS 回调线程仍通过 `send` 投递。
   影响：空闲唤醒从 10 次/秒降为 0；热键响应路径不变。

4. **本地终端渲染路径每帧读取 CWD 文件/`/proc`**
   证据：`crates/terminal_view/src/view.rs:3397` 每次 render 调 `latest_working_dir()`；macOS 走 `std::fs::read_to_string(local_cwd_file)`（`crates/terminal/src/terminal.rs:590-593`），Linux 走 `read_link("/proc/<pid>/cwd")`（`:596-602`）；`sync_local_working_dir` 在每次 Wakeup 也调用一次。
   改动：新增 300ms TTL 缓存字段 `local_cwd_cache`，`latest_working_dir()` 命中缓存时直接返回；SSH 终端（无 pid/file）保持零 syscall。
   影响：CWD 状态最多滞后 300ms，对 UI 展示与文件面板可接受。

5. **CI 的重复工作**
   - `.github/workflows/ci.yml`：macOS job 在 “Focused checks” 中跑 `cargo test -p main` / `cargo test -p gpui-component`，随后 “Test MacOS” 又跑 `cargo test --all`，前者被完全覆盖。删除重复测试，保留 `cargo check`。
   - `[profile.dev.build-override]` 经外部评审判定为“不可证真、影响所有贡献者本地构建”的基建改动，移出本批次，待单独做 CI 时长 A/B 后再评估。

## 3. 明确不做（后续批次）

- DB 会话池化与 `db_equals` 语义调整（需 reset 语义与真实数据库集成测试）。
- EditTable 水平虚拟化、`VirtualList` 布局缓存、编辑器高亮缓存（需视觉回归）。
- SFTP 上传流水线、目录并发。
- AI 流式协议改为 delta-only。
- 启动链路后台化（主密钥恢复、PTY 探测、tab_state 单次解析）。
- 度量基建（criterion / profiler / 帧耗时 HUD）。

## 4. 子任务与状态

- [x] 4.1 缓存清理任务 `.detach()`（`main/src/omnihub_app/mod.rs`）+ 清理逻辑单测（`crates/db/src/cache_manager.rs`）
- [x] 4.2 `machine_id()` 进程内缓存（只缓存成功值，`crates/core/src/key_storage.rs`）
- [x] 4.3 热键事件驱动（`main/src/app_init.rs`，改用 `futures::channel::mpsc`）
- [x] 4.4 本地终端 CWD TTL 缓存（`crates/terminal/src/terminal.rs`，5 处构造点 + 纯函数单测）
  - 已知取舍：`sync_local_working_dir` 与渲染共用 300ms 缓存，`WorkingDirChanged` 事件最多延迟 300ms 发射；若 `cd` 恰好发生在缓存窗口内且此后不再有 Wakeup，事件会等到下一次终端事件才补发。显示层 `latest_working_dir()` 在缓存过期后立即返回新值，不会显示错误目录。接受该窗口（人眼对路径栏变化不敏感）。
- [x] 4.5 CI 去重（`.github/workflows/ci.yml`）；dev `build-override` 按外部评审意见移出本批次（无法证真收益，改为独立验证）
- [x] 4.6 验证与文档（含外部代码评审反馈处置）

## 5. 验收标准

- `cargo check -p main -p one-core -p terminal -p gpui-component` 通过，无新增 warning。
- `cargo test -p terminal`、`cargo test -p db`、`cargo test -p one-core`、`cargo test -p main` 通过。
- `cargo fmt --check` 干净。
- 改动行无新增 clippy 告警（沿用 CI 的差异作用域门禁口径）。
- 代码注释说明每处改动的“为什么”。

## 5.0 验证结果（2026-11-23）

- `cargo check -p terminal -p one-core -p main`：通过（40.79s，无新增 warning）。
- `cargo test -p terminal -p db -p one-core -p main`：全部通过。db 418（+1 新增清理用例）、terminal 99（+1 新增缓存边界用例）、one-core 245、main 110，doctest 通过。
- `cargo fmt --check`：干净。
- `cargo clippy -p terminal -p db -p one-core -p main --all-targets`：完成；改动文件中的告警均为历史存量（key_storage 185/313/513、terminal 88/119/2027/2246/3053/3163、cache_manager 613），改动行无新增告警。

## 5.1 各项验证方式（对照外部评审意见）

- 清理循环：新增 `cleanup_removes_only_expired_cache_files` 单测；运行期由既有 `Cache cleanup: removed N expired files` 日志确认实际执行。
- `machine_id`：只缓存成功值；运行期可用 `fs_usage`/进程监视确认 `ioreg` 只出现一次。
- 热键：手动按热键验证窗口切换；空闲 CPU 相比改动前不再有 10Hz 定时器唤醒。
- CWD：`local_cwd_cache_expires_after_refresh_interval` 单测钉住 300ms 边界；终端内 `cd` 后目录栏变化延迟应 ≤300ms。
- CI：删除的是被 `cargo test --all` 完全覆盖的重复步骤，覆盖范围不变；job 名称未变，不影响分支保护。

## 6. 风险与缓解

| 风险 | 缓解 |
|---|---|
| CWD 缓存导致状态滞后 | TTL 取 300ms；提示符/命令完成后仍有 Wakeup 触发，滞后上限固定 |
| 热键通道类型变化影响平台编译 | 使用 `tokio::sync::mpsc`；三平台均编译检查（本机 macOS + CI matrix） |
| machine_id 缓存在测试间共享 | 只缓存系统级机器 ID，与 HOME/salt 无关；不改变派生输入 |
| 清理任务首轮删除量较大 | 清理本身在后台线程（`smol::unblock`），不阻塞 UI；仅删除过期文件 |
| CI 删测试导致覆盖下降 | `cargo test --all` 仍在同一 job 后续执行，覆盖不变 |

## 7. 实施顺序

4.1 → 4.2 → 4.5 → 4.3 → 4.4 → 4.6。前四项互不依赖；4.4 改动面最大（结构体字段 + 5 处构造点），放在最后。

## 8. 外部评审与反馈处置

- 计划评审：要求只缓存成功的 `machine_id`、为清理循环补测试、热键优先用已有依赖的 futures channel、build-override 单独验证。均已采纳。
- 代码评审（P1/P2）：
  - P1-1「TTL 缓存可能让 `WorkingDirChanged` 永久丢失」：核实 `TerminalEvent::WorkingDirChanged` 处理器使用事件载荷而非 `latest_working_dir()` 二次拉取；另在 OSC 7 分支主动丢弃 CWD 缓存，把可能的陈旧窗口压回一帧。本地终端事件路径仍存在 ≤300ms 延迟，已记录为设计取舍。
  - P1-2「CI 移除测试是否降低覆盖」：确认同一 macOS job 后续有 `cargo test --all`，且 `crates/db` dev-dependencies 含 `tempfile`，覆盖不变。
  - P2-1「测试依赖 fallback 分支的隐式前提」：测试内新增断言，钉住 `CachedEntry` 解析必须失败。
  - P2-2「`read_at` 在 syscall 前采样」：改为读取完成后取 `Instant::now()`。
  - 其余项（RefCell 重入、SSH 回退、热键 token、`machine_id` 并发）评审确认无回归。

## 9. 备注

- 本批次不提交 commit，等待用户明确指令。

## 10. 完成总结

- 交付：4 个运行时修复（磁盘缓存清理启用、`machine_id` 缓存、热键事件驱动、终端 CWD 缓存）+ 1 项 CI 去重 + 2 个新单测。
- 验证：`cargo check` 干净；db 418 / terminal 99 / one-core 245 / main 110 全绿；`cargo fmt --check` 干净；改动行无新增 clippy 告警。
- 经验：
  - GPUI `Task` 必须显式 `.detach()`，`let _ =` 会静默取消后台循环；这类“从未运行过的代码”需要测试护航。
  - `cargo check` 不编译 `#[cfg(test)]`，新增测试字段/导入要靠 `cargo test` 暴露（本批次确实因此先红后绿）。
  - 缓存成功值而非失败值：负缓存会把瞬时失败固化为长期降级。
- 后续：度量基建（criterion / profiler / 帧耗时）、DB 会话池化、表格水平虚拟化、SFTP 上传流水线仍是下一阶段重点。
