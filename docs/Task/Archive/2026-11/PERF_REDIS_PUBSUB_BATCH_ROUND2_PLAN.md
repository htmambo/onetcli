# 第二轮性能优化：Redis Pub/Sub 消息消费合并通知

**Status**: ✅ Completed (completion: 2026-11-24)
**Created**: 2026-11-24
**Creator**: Claude Code
**Branch**: refactor/remove-external-db-drivers

## 1. 背景

上一批把 Pub/Sub 消息列表改为 `uniform_list` 虚拟化后，绘制成本已与缓冲长度解耦；但消费循环仍然是「每条消息一次实体更新 + 一次 `cx.notify()`」：

```rust
while let Some(msg) = handle.recv().await {
    this.update(cx, |view, cx| view.push_received_message(msg, cx));
}
```

高频频道下，UI 线程需要为每条消息承担一次跨线程实体更新；单帧内到达上千条消息时更新次数也随之线性增长。合并同一时刻已到达的消息可以显著降低这部分开销，且不改变消息顺序、缓冲上限与可见行为。

## 2. 范围

- `crates/redis_view/src/redis_pubsub.rs`
  - `RedisPubSubHandle` 新增 `try_recv()`（非阻塞取出已到达消息）。
- `crates/redis_view/src/redis_tool_view.rs`
  - 新增 `MAX_PUBSUB_BATCH: usize = 512`（单次 UI 更新的合并上限，避免一次更新占用 UI 线程过久）。
- `crates/redis_view/src/redis_tool_actions.rs`
  - 消费循环：先 `recv().await` 拿到一条，再 `try_recv()` 抽取同批消息（最多 `MAX_PUBSUB_BATCH` 条），一次 `this.update` 内写入并 `cx.notify()`。
  - `push_received_message` 改为 `push_received_messages`，缓冲追加/裁剪逻辑抽成纯函数 `append_received_messages`。
  - 新增单测：批量追加保持顺序、超过上限丢弃最旧、空批次不触发更新。

## 3. 明确不做

- 不改订阅/取消订阅协议、监听任务生命周期与环形缓冲上限（1000）。
- 不引入定时批量窗口（不做人为延迟）；只合并「已经到达」的消息。
- 不改消息内容解析与渲染。

## 4. 子任务与状态

- [x] 4.1 消费循环批量合并 + 缓冲纯函数
- [x] 4.2 验证与归档

## 5. 验收标准

- `cargo test -p redis_view` 通过（新增缓冲语义用例）。
- `cargo check -p main` 通过。
- `cargo fmt --check` 干净；改动文件 clippy 零新增。
- 走查：消息顺序不变；超过 512 条的突发消息会在后续循环继续被取出；缓冲上限与裁剪方向不变。

## 6. 风险与缓解

| 风险 | 缓解 |
|---|---|
| 批次过大导致单次更新卡顿 | 上限 512 条/次；剩余消息在下一轮 `recv()` 立即取出 |
| `try_recv` 在连接断开时行为 | `TryRecvError` 统一转为 `None`，下一轮 `recv().await` 返回 `None` 并走原有「订阅关闭」路径 |
| 批量写入改变消息顺序 | 仍按 `push_back` 顺序追加，测试钉住 |
| 实体已释放 | 沿用 `this.update(...).ok()`，批数据随闭包丢弃 |

## 7. 验证结果

- `cargo fmt --check`：通过。
- `cargo test -p redis_view`：39 通过 / 0 失败（新增 `batching_appends_in_order_and_drops_oldest_beyond_cap`）。
- `cargo check -p main`：通过。
- `cargo clippy -p redis_view --all-targets`：改动文件零告警。
- `git diff --check`：干净。
- 未做：GUI 手工回归；高频频道下的实际消息吞吐/帧时间采样。

## 8. 外部评审

`mcp__coding-bridge__review_plan` 返回 `API HTTP 429: Token Plan Person monthly quota limit exceeded`，本批次未取得外部评审结论。

## 9. 备注

- 本项是上一批（Pub/Sub 列表虚拟化）的配套优化，两项合起来才覆盖「高频消息 → UI 更新 → 绘制」的完整链路。
