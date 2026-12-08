**状态**: ✅ 已完成 (完成时间: 2026-12-08)
> 对应 fullauto 状态：.omc/fullauto/security-perf-batch1/state.json

## 任务目标

分批实施已审查的安全/性能/构建优化，本批次覆盖：S-1（access/refresh token 分离）、S-2（删除死依赖）、S-3（发布签名警告）、S-4p（降低 pub 可见性）、S-5（HTTP 安全头）、P-2（PTY 轮询优化）、P-3（render 路径分配）、P-7（AtomicU64）、B-3（workspace 版本对齐）、B-4（toolchain 锁版）。

## 问题分析

见 .omc/fullauto/security-perf-batch1/spec.md

## 子任务列表

- [x] S-2: 删除 ferrum-flow 死依赖 ✅
- [x] S-4p: generate_key_verification_v1 降为 #[cfg(test)] 门控 ✅
- [x] B-3: reqwest_client workspace 版本对齐 ✅
- [x] B-4: rust-toolchain.toml 回退 stable 并记录原因 ✅
- [x] P-2: PTY 通道改 std::sync::mpsc + 泵线程桥接（REJECTED→修复→APPROVED） ✅
- [x] P-3: 删除 render 路径 `.to_lowercase().clone()` 双重分配 ✅
- [x] P-7: session_counter 改 AtomicU64（同步函数） ✅
- [x] S-3: main/build.rs 发布签名密钥缺失警告 ✅
- [x] S-5: sync_server 加 @fastify/helmet（app.ts line 125 注册） ✅
- [x] S-1: access/refresh token 分离（DB 迁移 + 旋转逻辑 + 32 个测试通过） ✅

## 预期效果和验收标准

- `cargo build -p db -p terminal -p one-core` 通过
- `cargo test -p one-core -p db -p terminal` 通过
- `npm run check` (sync_server) 通过
- `npm test --workspace server` 通过
- `rg 'ferrum' crates --type rust` 为空

## 风险评估和缓解措施

- S-1 DB 迁移：用 `ALTER TABLE ... ADD COLUMN IF NOT EXISTS` 幂等处理
- P-7 AtomicU64：generate_session_id 改同步函数，调用方无 await；需确认调用点
- B-3 workspace 对齐：先确认 workspace 有对应依赖声明

## 实施顺序和依赖关系

第一组（无依赖，可并行）：S-2、S-4p、B-3、B-4、P-3
第二组（基于第一组）：P-2、P-7、S-3
第三组（独立 TS）：S-5
第四组（最复杂）：S-1

## 外部审核意见（Phase 0）
- provider: coding-bridge
- verdict: 未参与（MCP 不可用）

## 验证结果（2026-12-08）

- `cargo build -p terminal -p db -p one-core`：通过，无编译错误
- `cargo test -p terminal -p db -p one-core`：通过
- `npm test`（sync_server）：32/32 通过
- `npm run check`（sync_server TypeScript）：通过
- `rg 'ferrum' crates --type rust`：无结果（S-2 验证）
- `@fastify/helmet` 在 app.ts line 125 已注册（S-5 验证）

## Runtime Decisions

### File: crates/terminal/src/terminal.rs
- fix-1: PTY 消费端改为泵线程桥接（阻塞 recv 移出 async 任务体）(Phase handwritten, 2026-12-08, provider=coding-bridge)
  - Review verdict: REJECTED（第一轮：直接使用阻塞 recv，P0 UI 冻结风险）
  - Review issues: R1 阻塞调用冻结执行器；R2 取消安全回归；R3 背压丢失；R4 退出静默；R6 两处复制
  - 调整: 抽取 `spawn_host_event_pump` 辅助函数，泵线程桥 std→tokio 通道
- fix-2: 泵线程加固（区分退出路径、去 panic 化、修正注释）(Phase handwritten, 2026-12-08, provider=coding-bridge)
  - Review verdict: APPROVED
  - Review issues: R1 退出日志未区分；R2 `.expect()` panic；R3 注释误导；R4 unbounded 背压（已接受）
  - 调整: loop+match 区分两条退出路径，`if let Err(err)` 替代 expect，注释修正

### File: crates/core/src/crypto.rs
- fix-1: generate_key_verification_v1 改 #[cfg(test)] 门控（S-4p + 消除 dead_code 告警）(Phase handwritten, 2026-12-08, provider=coding-bridge)
  - Review verdict: APPROVED（聚合复审）
  - Review issues: 无风险；安全净收益（弱 KDF 移出生产二进制）
