# 第二轮性能优化：布局保存去重生效（5s 防抖）

**Status**: ✅ Completed (completion: 2026-11-24)
**Created**: 2026-11-24
**Creator**: Claude Code
**Branch**: refactor/remove-external-db-drivers

## 1. 背景

第三批（启动读取与状态持久化）收尾时发现：`crates/core/src/tab_persistence.rs::schedule_save` 接受 `&mut Option<TabContainerState>`，但只做了 `.clone()`，从未把本次 dump 的状态写回。调用方 `OmniHubApp` 的 `last_layout_state` 始终是 `None`，因此「状态未变化则跳过保存」的去重从未生效——每次 `LayoutChanged` 事件在 5s 防抖后都会完整 dump、序列化并写盘两份 JSON，即使布局完全没变。

## 2. 范围

- `crates/core/src/tab_persistence.rs`
  - `schedule_save` 改为按值接收 `Option<TabContainerState>`，返回 `Task<Option<TabContainerState>>`：派发保存时产出本次状态，无需保存（未变化）或被取消时产出 `None`。
- `main/src/omnihub_app/mod.rs`
  - `save_layout` 签名改为 `&mut Context<Self>`，用一个外层 Task 持有防抖任务；防抖完成后把产出的状态写回 `self.last_layout_state`。
  - 外层 Task 被新的布局变化替换时，`drop` 掉内部防抖 Task，继续起到「重置 5s 计时」的作用。

## 3. 明确不做

- 不改 `spawn_save_tab_state` 的序号/写锁机制与退出 flush。
- 不改 30s 恢复循环的保存路径（它有自己的 `last_background_recovery_state` 比较）。
- 不改持久化文件格式。

## 4. 验收标准

- `cargo check -p main -p one-core` 通过。
- `cargo test -p main -p one-core` 通过。
- `cargo fmt --check` 干净；改动行 clippy 零新增。
- 走查：连续 `LayoutChanged` 只会保留最后一个防抖任务；布局未变化时不再序列化/写盘；`last_layout_state` 在每次派发保存后被记录。

## 5. 风险与缓解

| 风险 | 缓解 |
|---|---|
| 记录状态早于后台写盘完成，写失败后不再重试 | 退出路径（`close_guard` flush / `on_app_quit`）仍会同步落盘；下一次布局变化也会重试 |
| 外层 Task 替换导致状态记录丢失 | 只影响「多保存一次」的效率，不影响正确性 |
| 30s 恢复循环写入带 overrides 的状态 | 两条路径各自保留自己的比较基线；恢复语义与原实现一致 |

## 6. 验证结果

- `cargo fmt --check`：通过。
- `cargo check -p main -p one-core`：通过。
- `cargo test -p main -p one-core`：main 111 / one-core 246 通过，0 失败。
- `cargo clippy -p one-core -p main --all-targets`：改动行零新增告警。
- `git diff --check`：干净。
- 未做：GUI 手工回归；实际写盘次数/耗时的运行时采样。

## 7. 外部评审

`mcp__coding-bridge__review_plan` 与 `review_code` 仍返回 `API HTTP 429: Token Plan Person monthly quota limit exceeded`，本批次未取得外部评审结论。

## 8. 备注

- 本项来自第三批任务文档 §10 的「发现但未纳入」清单，修复范围仅两处调用面，未引入新状态存储。
- 去重比较的是 `dump` 出的完整 `TabContainerState`；滚动位置、活动标签等字段变化仍会触发保存，语义与设计意图一致。
