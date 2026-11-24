# 第二轮性能优化：Redis Pub/Sub 消息列表虚拟化

**Status**: ✅ Completed (completion: 2026-11-23)
**Created**: 2026-11-23
**Creator**: Claude Code
**Branch**: refactor/remove-external-db-drivers

## 1. 目标与背景

审计发现 Redis 工具页的 Pub/Sub「消息」页签（`crates/redis_view/src/redis_tool_layout.rs`）把 `received_messages`（上限 1000 条）**一次性全部构建成元素**，装进一个 `overflow_y_scroll` 容器：

- 每收到一条消息都会 `cx.notify()` 触发整页重渲染，可见与不可见的消息行全部重建；
- 每行渲染都执行 `format!("%H:%M:%S.%3f")` 并克隆 `channel` / `pattern` / `payload` 字符串；
- 高频频道下，重渲染成本随缓冲长度线性增长，滚动与输入都会卡顿。

本批次把消息列表改为 `uniform_list` 虚拟化：只构建可见行，滚动与渲染开销与缓冲总量解耦。行格式、缓冲上限、页签结构与数据来源均不变。

## 2. 范围

- `crates/redis_view/src/redis_tool_layout.rs`
  - `render_received_messages`：把 `v_flex` + 全量循环改为 `uniform_list("redis-pubsub-messages", len, cx.processor(...))`，闭包内按 `visible_range` 取行。
  - 新增按索引取行的渲染路径（`this.received_messages.get(index)`，越界返回空元素），复用既有 `render_message_row`。
  - 保留表头、空状态、最小高度与 `flex_1` 布局；消息按时间正序、最新在下（与现状一致）。
- 不新增依赖；`uniform_list` 来自 gpui，同 crate 的 `key_value_view.rs` 已有相同用法。

## 3. 明确不做

- 不改消息接收/缓冲逻辑（`push_received_message`、`MAX_RECEIVED_MESSAGES = 1000`）。
- 不引入自动滚底行为（现状也没有；需要单独交互设计）。
- 不合并 `cx.notify()` 的调用频率（属于上游消息泵节流，另开批次）。

## 4. 子任务与状态

- [x] 4.1 消息列表改用 `uniform_list` 虚拟化
- [x] 4.2 验证与归档

## 5. 验收标准

- `cargo check -p redis_view` 通过，无新增 warning。
- `cargo test -p redis_view` 保持通过。
- `cargo fmt --check` 干净；改动行 clippy 零新增。
- 代码走查：渲染路径不再对全部消息建元素；行高由统一单行样式保证（`truncate` + 固定 padding）。

## 6. 风险与缓解

| 风险 | 缓解 |
|---|---|
| `uniform_list` 按首行测量行高，行高不一致会错位 | 消息行全部单行（各列 `truncate`），padding/字号统一，天然等高 |
| `cx.processor` 闭包与外部借用冲突 | 列表构建放在 `render_received_messages` 内，只用 processor 提供的 `&mut Self` 取数据 |
| 越界索引（渲染与数据变更交错） | 取行时 `get(index)`，越界返回空元素 |
| 滚动位置语义变化 | `uniform_list` 自带滚动；初始位置与现状一致（顶部），未新增自动滚动 |

## 7. 实施顺序

4.1 → 4.2。

## 8. 验证结果

- `cargo fmt --check`：通过。
- `cargo test -p redis_view`：38 通过 / 0 失败。
- `cargo check -p main`：通过（依赖方编译无影响）。
- `cargo clippy -p redis_view --all-targets`：改动文件零告警。
- 实现要点：`uniform_list("redis-pubsub-messages", count, cx.processor(...))` 只构建 `visible_range` 内的行；`render_message_row_at` 用 `received_messages.get(index)` 防越界；表头、空状态、缓冲上限与消息顺序不变。
- 未做：GUI 手工回归与高频频道下的实际帧时间采样（仓库暂无 benchmark 设施）。

## 9. 外部评审

`mcp__coding-bridge__review_plan` 两轮尝试均返回 `API HTTP 429: Token Plan Person monthly quota limit exceeded`，**本批次未取得外部计划评审**；仅经本地静态检查与测试验证。代码评审同样因配额不可用，未取得结论。

## 10. 已知取舍

- 没有自动滚动到最新消息：与原实现一致；如需「跟随最新」交互应单独设计（用户上滚时暂停跟随等）。
- `push_received_message` 仍是每条消息一次 `cx.notify()`；高频频道下的通知合并属于上游消息泵节流，另开批次。
