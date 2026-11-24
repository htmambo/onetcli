# 第二轮性能优化：SFTP 上传流水线并发提升

**Status**: ✅ Completed (completion: 2026-11-24)
**Created**: 2026-11-24
**Creator**: Claude Code
**Branch**: refactor/remove-external-db-drivers

## 1. 背景

审计提到「SFTP 上传流水线」。核对依赖源码后确认：`russh-sftp 2.3.0` 的高层 `File::write_all` **已经内建写流水线**——`poll_write` 使用 `write_nowait` 发送写请求并按顺序回收 ack（`write_acks` 队列），达到并发上限时背压等待。因此上传路径并非「一个 chunk 一个 RTT」；真正的上限是 `Config::max_concurrent_writes`，默认仅 **8**。

在高延迟链路或服务器 `limits@openssh.com` 单包上限较小的场景下，8 个在途写容易受 RTT 限制。本批次通过会话配置提升在途写数量，而不是自研一套写流水线——排序、背压与错误传播继续由库负责，风险更低。

## 2. 范围

- `crates/sftp/src/russh_impl.rs`
  - 新增 `SFTP_MAX_CONCURRENT_WRITES: usize = 32` 与 `sftp_session_config()`（其余字段取默认值）。
  - 两处 `SftpSession::new` 改为 `SftpSession::new_with_config(..., sftp_session_config())`（共享连接与独占连接各一处）。
- 单文件上传与目录上传都走同一个 `SftpSession`，因此两条路径同时受益。

## 3. 明确不做

- 不自研基于 `RawSftpSession` 的上传流水线（高层 `File` 已保序流水线；自研会重复实现 ack 排序与背压）。
- 不改下载流水线（已有 `pipelined_download`，阈值为 512 KB）。
- 不改 `max_packet_len`（默认 256 KiB）与请求超时（默认 10s）。
- 不改进度回调频率与 UI 展示。

## 4. 验收标准

- `cargo test -p sftp` 通过。
- `cargo check -p main` 通过。
- `cargo fmt --check` 干净；改动行 clippy 零新增。
- 走查：两处会话创建都使用新配置；并发上限远低于内存风险阈值（32 × 单包上限）。

## 5. 风险与缓解

| 风险 | 缓解 |
|---|---|
| 在途写增多导致内存占用上升 | 上界为 32 × 单包上限（默认约 256 KiB），会话级约 8 MiB 峰值，上传结束即释放 |
| 服务器不接受过多并发写 | SFTP 协议按 offset 写入，库按序回收 ack；失败会通过 `poll_drain_writes` 传播为 `write_all` 错误 |
| 写顺序错乱 | 由库的 `write_acks` 队列保证顺序，本次未改写入逻辑 |
| 高延迟链路收益不明显 | 该场景正是本改动的目标；低延迟下占比小、无副作用 |
| 无网络集成测试 | 依赖库既有测试与实机回归；本改动仅调整配置，不改变控制流 |

## 6. 验证结果

- `cargo fmt --check`：通过。
- `cargo test -p sftp`：13 通过 / 0 失败。
- `cargo check -p main`：通过。
- `cargo clippy -p sftp --all-targets`：改动行零新增告警（第 238 行既有 base64 `unwrap` 为存量代码）。
- `git diff --check`：干净。
- 未做：真实 SFTP 服务器上的上传吞吐对比（需高延迟或小单包上限的服务器）；GUI 手工回归。

## 7. 外部评审

`mcp__coding-bridge__review_plan` / `review_code` 返回 `API HTTP 429: Token Plan Person monthly quota limit exceeded`，本批次未取得外部评审结论。

## 8. 备注

- 若后续需要进一步压榨带宽，可在真实链路采样后调高该常量，或按服务器 `limits.write_len` 动态选择；本次不引入自适应逻辑。
- 目录上传仍是「逐文件串行」；单文件内部已流水线。跨文件并行涉及目标目录冲突与进度语义，未纳入本批次。
