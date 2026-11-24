# 第二轮性能优化：启动期主密钥恢复后台化

**Status**: ✅ Completed (completion: 2026-11-23)
**Created**: 2026-11-23
**Creator**: Claude Code
**Branch**: refactor/remove-external-db-drivers

## 1. 目标与背景

审计发现 `HomePage::new`（`main/src/home_tab.rs`）在 UI 线程同步执行 `crypto::try_restore_master_key()`：

- 读取密钥存储后端（macOS Keychain / Windows DPAPI / 本地加密文件）；
- `verify_master_key` + `derive_key_v3` 执行 Argon2id（单次约 50–150ms，见 `crates/core/src/crypto.rs` 注释）；
- 期间阻塞首帧与窗口内容构建。

本批次把主密钥恢复移到后台线程，连接列表在恢复完成后统一加载，启动首帧不再等待 Keychain 与 KDF。

## 2. 范围

- `main/src/home_tab.rs`
  - `HomePage` 新增 `master_key_restore_pending: bool`。
  - `HomePage::new`：删除同步 `try_restore_master_key()`，改为 `cx.spawn` + `smol::unblock(crypto::try_restore_master_key)`；完成后回到 UI 线程处理三种结果（恢复成功 / 有验证文件但失败 → 置解锁提示 / 首次使用），再调用 `load_connections`。
  - `load_connections`：恢复未完成时直接返回，避免“锁定”分支清空列表。
  - 恢复成功后若 `current_user` 已存在则补一次 `trigger_sync`（覆盖“会话恢复早于密钥恢复”的时序；反方向由 `try_restore_session` 自己的 `has_master_key()` 判断覆盖）。
- 不改存储后端、验证数据格式、解锁对话框与错误文案。

## 3. 明确不做

- 不改 `load_connections` 的解密路径（已在 tokio 线程池）。
- 不改 Keychain/DPAPI/本地文件实现。
- 不引入新的重试或降级策略（恢复失败仍走原「提示输入密钥」路径）。

## 4. 子任务与状态

- [x] 4.1 主密钥恢复后台化 + 连接加载时序调整
- [x] 4.2 验证与归档

## 5. 验收标准

- `cargo check -p main` 通过，无新增 warning。
- `cargo test -p main -p one-core` 通过。
- `cargo fmt --check` 干净；改动行 clippy 零新增。
- 走查确认：`HomePage::new` 不再同步调用 `try_restore_master_key`；恢复完成前 `load_connections` 不会清空/报锁定；恢复后连接列表与解锁提示行为与原来一致。

## 6. 风险与缓解

| 风险 | 缓解 |
|---|---|
| 恢复完成前用户触发需要密钥的操作 | 窗口内 <300ms；既有 `ensure_master_key_ready_*` 会给出解锁引导，恢复完成后密钥就绪，不影响后续重试 |
| 会话恢复与密钥恢复完成顺序互换 | 两个方向都有补偿：会话侧 `has_master_key()` 自动同步；密钥侧在 `current_user` 已存在时补 `trigger_sync` |
| 后台线程写全局加解密密钥 | `ENCRYPTION_KEY` / `ENCRYPTION_KEY_V3` 均为 `RwLock`，所有读写通过锁；Keychain/DPAPI/文件后端线程安全 |
| 用户手动解锁与后台恢复竞争 | 时长窗口内无法完成手动输入；两者写同一把已验证的主密钥，结果一致 |
| 启动期间连接事件触发 `load_connections` | 新增 pending 守卫直接返回；恢复完成统一加载 |

## 7. 实施顺序

4.1 → 4.2。

## 8. 验证结果

- `cargo fmt --check`：通过。
- `cargo check -p main`：通过。
- `cargo test -p main -p one-core`：main 111 通过 / one-core 246 通过，0 失败。
- `cargo clippy -p main --all-targets`：`home_tab.rs` 改动行零新增告警。
- `git diff --check`：干净。
- 实现要点：`HomePage::new` 中 `try_restore_master_key()` 改为 `cx.spawn` + `smol::unblock` 后台执行（`.detach()` 防止 Task drop 取消）；`master_key_restore_pending` 期间 `load_connections` 直接返回；恢复完成回 UI 线程按原三分支处理并加载连接；会话恢复与密钥恢复两个完成顺序都补了自动同步触发。
- 未做：GUI 手工回归（启动首帧、解锁提示、连接列表、自动同步）；冷启动耗时采样。

## 9. 外部评审

`mcp__coding-bridge__review_plan` 返回 `API HTTP 429: Token Plan Person monthly quota limit exceeded`，**本批次未取得外部评审**；`review_code` 同样受配额限制。仅经本地静态检查与测试验证。

## 10. 已知取舍

- 恢复失败分支在后台完成后再置 `master_key_unlock_prompt_pending`，解锁对话框改由 `cx.notify()` 触发的后续帧弹出（原为构造期同步设置）；用户可见差异是晚一帧出现。
- 密钥恢复完成前（约百毫秒级）用户若强行发起需要密钥的操作，仍走既有 `ensure_master_key_ready_*` 引导；该窗口内人工完成解锁输入不现实，且两条路径写入的是同一把通过验证的主密钥。
