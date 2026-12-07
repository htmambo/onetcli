# 项目深度审计整改与优化实施计划

**Status**: 历史审计清单；2026-12-07 增量实施与验收以 [PROJECT_OPTIMIZATION_20261207_PLAN.md](PROJECT_OPTIMIZATION_20261207_PLAN.md) 为准。旧勾选不代表本轮现状。
**Created**: 2026-12-06
**Creator**: MCode
**Baseline**: `a5f0793d0184ef9e3a1fff6731b5d4f9a51a4f1e`
**Branch**: `refactor/remove-external-db-drivers`

## 1. 目标与边界

在不改变数据库、SSH/SFTP、终端、AI 与同步产品主流程的前提下，优先消除已确认的数据损坏、安全和并发缺陷，再治理资源放大与工程门禁。所有高风险改动先补回归测试，分批实施、分批验证，不执行 commit/push/PR。

不在本地伪造生产签名密钥，不操作真实用户数据库或线上服务，不启动会写真实配置的 GUI。生产密钥分发、TLS 反向代理和真实服务器性能验证属于运维后续项，代码与测试支持仍应落地。

## 2. 执行与回滚规则

- 工作量：S 为局部修复，M 为跨文件/状态机改造，L 为协议或跨端迁移。
- 每批在 `target/tmp/audit-remediation/<batch>/` 保存前后 `git diff --binary`、文件清单与测试日志；不使用可能裹挟其他工作的 stash。该目录会被 `cargo clean` 清除，跨批同文件回滚须按相反顺序。
- 同一 API/同一错误类连续阻塞 3 次时记录残余风险并切换独立任务，不通过扩大重写硬闯。
- 每批完成进行定向测试和 External Review MCP code 审查；最终执行全量验证与 diff 审计。
- 文档状态：⏳ 待办，🔄 进行中，✅ 完成，⚠️ 有界遗留。

## 3. 实施批次

### Batch 0：工程护栏先行（S/M）

- [ ] 0.1 为 `one-core`、`db`、`ipc`、`terminal`、`terminal_view`、`assets` 增加 workspace lint 继承，修正暴露的新告警。
- [ ] 0.2 修复 `scripts/check_clippy_diff.py` 仅按路径+lint code 豁免导致的新告警漏门，补 JSON fixture 测试。
- [ ] 0.3 `sync_server` 测试脚本覆盖全部 `*.test.ts`，新增认证/同步路由最小冒烟；CI 增加 `npm ci/check/test/build/audit`。
- 验证：清单继承检查、Python fixture、Node 测试、Rust 受影响 crate check。

### Batch 1：迁移与本地持久化（L）

- [ ] 1.1 Rust `run_migrations` 使用 `BEGIN IMMEDIATE`，SQL 与版本同事务；删除错误文本整段豁免，记录版本、结果与失败原因。
- [ ] 1.2 Node 迁移使用 better-sqlite3 immediate transaction，保证并发启动串行与失败可重试。
- [ ] 1.3 增加证书中间态识别/前向修复；补登记并修正 `20260510000001_ssh_key_content.sql`，用应用层读取旧私钥文件，失败保留旧数据。
- [ ] 1.4 破坏性迁移前一致性备份：同数据目录备份、磁盘空间预检、保留最近版本，测试不触碰真实 HOME。
- [ ] 1.5 `auth.json`、`settings.json` 原子写入、Unix 0600、收紧既有宽松权限；敏感日志不输出 token、私钥或 SQL 原文。
- 验证：ADD 后 UPDATE 失败、版本插入失败、并发 starter、旧私钥升级、0644 收紧、写失败旧文件不变。

### Batch 2：SFTP 完整性与路径安全（L）

- [ ] 2.1 两条流水线传递 `Result<Chunk>`，非 EOF 错误立即传播；校验短读、偏移与最终字节数。
- [ ] 2.2 固定 worker/取消令牌替代每块失控任务；读写错误、取消后回收全部任务与远端句柄。
- [ ] 2.3 下载写同目录临时文件，flush+sync 后按平台原子替换，失败保留旧目标。
- [ ] 2.4 服务端目录项与递归相对路径按组件校验；拒绝绝对路径、父段、分隔符与符号链接逃逸，必要时采用 dirfd/O_NOFOLLOW。
- 验证：首块后读错、合法 EOF/短读、磁盘错、取消、恶意 `../`/反斜杠/绝对路径/软链；两条路径均断言旧目标不变。

### Batch 3：数据库事务、TLS 与行数上限（M/L）

- [ ] 3.1 SQLite/MySQL/PostgreSQL 流式事务把进度 receiver 关闭视为取消并 ROLLBACK，传播 commit/rollback 错误。
- [ ] 3.2 PostgreSQL 证书链、主机名、签名错误绝不无 TLS 重连；仅明确的不支持 TLS 兼容错误保留用户决策路径，自签 CA 配置继续可用。
- [ ] 3.3 `max_rows=N` 统一定义为最多物化 N 行并置 truncated；PostgreSQL 为保留晚到错误继续 drain，其他驱动按协议读取上限；用户更小 LIMIT 优先，导出的 `None` 保持有意无界。
- [ ] 3.4 行数限制下沉驱动游标/读取循环；个别协议不能实现时记录等价降级，不允许静默退回完整物化后截断。
- 验证：三驱动两条 INSERT 后 drop receiver 均零落库；伪 TLS 服务证明证书错误后不明文重连；CTE/SHOW/大 LIMIT 均遵守物化上限。

### Batch 4：SSH 信任与会话状态机（L）

- [ ] 4.1 测试连接、DB/Redis 隧道和端口转发关闭自动学习；未知主机返回带指纹的结构化待确认状态，复用现有 TOFU，不改写已有 known_hosts。
- [ ] 4.2 SessionPool 用可保存完成状态的 shared future/watch 方案消除 `notify_waiters` 注册窗口，等待者共享连接结果。
- [ ] 4.3 connecting 增加取消安全清理、generation/epoch；abort、disconnect、invalidate 后迟到连接不能写回并被关闭。
- 验证：确定性通知屏障、成功/失败共享、connect abort 后重连、pending 时失效/断开；所有非交互入口未知主机均不写 known_hosts。

### Batch 5：更新、Provider 与远程桌面（M/L）

- [ ] 5.1 GitHub/自定义更新缺少、无法读取或不匹配 SHA256 时 fail-closed；fallback 同样强制校验，限制元数据/下载大小。
- [ ] 5.2 增加可配置签名清单验证、target/版本/过期时间绑定与防重放；仅配置真实公钥时启用，测试使用临时密钥。Provider 缺 SHA 立即失败并复用签名能力。
- [ ] 5.3 远程桌面自动剪贴板同步增加默认关闭的显式偏好，read_only 继续禁止外发；反向写入遵循同一授权。
- 验证：无哈希/错哈希/错签名/旧清单/target 混淆均不安装不执行；聚焦未授权时不读、不发、不覆写剪贴板。

### Batch 6：同步协议与账号安全（L）

- [x] 6.1 Rust/Web 同步引入版本化整体 bundle AEAD、AAD 和单调防回滚；新格式拒绝明文、篡改和错误密钥。
- [x] 6.2 新配置使用 V3 Argon2id verifier；旧 V1/明文包仅通过显式迁移信任流程导入并立即重加密，不自动应用，旧客户端收到不支持版本错误。
- [x] 6.3 建立 Rust/Web 共同 fixtures：V1/V2/V3、错钥、篡改、重放、AAD 错用户；结构化记录格式拒绝原因但不记秘密。
- [x] 6.4 改密与撤销其他会话原子执行，保留当前会话；离线设备后续收到 401。（前期批次已完成）
- [x] 6.5 非 loopback HTTP 先显示明确安全警告与 TLS 迁移指引，保留 loopback 开发；提供可配置严格 HTTPS 模式。
- 验证：跨端互操作、显式旧包迁移、被盗令牌失效、HTTP 警告/严格模式、无明文凭据日志。

### Batch 7：同步服务与本地资源治理（M/L）

- [ ] 7.1 `/sync/items` 游标分页、每页/每用户配额，Rust/Web 客户端循环兼容；增量游标使用稳定排序键。
- [ ] 7.2 过期会话定期清理、last_used 节流，scrypt 改异步且参数/编码不变；避免阻塞 Node event loop。
- [ ] 7.3 本地 SQLite pool 有界 checkout、idle 上限与等待超时；取消、竞争、无死锁测试及 active/idle/wait 指标。
- [ ] 7.4 AI/云同步前台 Repository 操作移入 blocking worker，前台只处理结果；锁竞争不阻塞 UI。
- 验证：多页无重无漏、配额 413/429、被盗会话 401、并发池不超上限、外部写锁时无前台长任务。

### Batch 8：桌面端数据放大（M/L）

- [ ] 8.1 终端恢复只提取网格尾部所需行，布局保存用 dirty generation/共享状态减少完整 dump 与深克隆。
- [ ] 8.2 AI 已完成消息使用稳定缓存键，流式版本不冲刷 LRU；传 delta 减少全文复制，长列表优先分页/窗口化。
- [ ] 8.3 只读结果网格不建立 `original_rows` 第二份快照，编辑时 COW。
- [ ] 8.4 主题 watch 100–200ms 防抖、过滤非主题文件、后台读取解析、内容未变不刷新所有窗口。
- [ ] 8.5 hosted PTY 响应改异步通知并聚合输出后再解析；默认关闭路径不回退。
- 验证：固定数据集断言单一份行数据、watch 突发一次 reload、终端只访问尾部；有 benchmark 时记录 p95/RSS/吞吐，否则明确未测。

### Batch 9：依赖、文档与结构收尾（S/M）

- [ ] 9.1 Dependabot 扩展到 Cargo/npm/GitHub Actions；不直接运行破坏性 `audit fix --force`，逐依赖升级并回归。
- [ ] 9.2 清理本次触及的未使用依赖与 SQL 错误原文日志；结构化日志不泄露敏感值。
- [ ] 9.3 仅为本次改动抽取纯状态机/helper，不做大型 UI 文件机械拆分；行数门禁只收紧不提高。
- [ ] 9.4 更新 README/使用文档中的同步迁移、TOFU、TLS、剪贴板、签名配置与回滚说明。

## 3.1 文件归属、依赖与回滚映射

本文件自身由主代理维护；各实施子任务只写所属文件。Batch 0 是护栏前置，Batch 1–6 为必须完成的首个质量里程碑，Batch 7–9 仍自动推进，但遇 API/平台边界可作有界降级并明示。

- Batch 0（S/M）：`crates/{core,db,ipc,terminal,terminal_view,assets}/Cargo.toml`、`scripts/check_clippy_diff.py` 及新测试、`sync_server/{package.json,server/package.json}`、`.github/workflows/ci.yml`。0.1 先统计每 crate 暴露量，按 crate 小批修复，unsafe 仅在审查后的 FFI 边界精确豁免；存量规模失控时记录而不大面积抑制。依赖后续所有代码批。
- Batch 1（L）：`crates/core/src/storage/{migration.rs,manager.rs,runtime_paths.rs,models.rs,sensitive_migration.rs}`、`crates/core/migrations/*`、`main/src/{auth.rs,setting_tab/app_settings.rs}`、`sync_server/server/src/db/{migrations.ts,database.ts}`。只依赖 Batch 0；迁移运行器先于具体证书迁移。
- Batch 2（L）：`crates/sftp/src/{russh_impl.rs,lib.rs}`、必要的下载辅助/测试文件、`crates/sftp_view/src/lib.rs`。单一路径工作流内顺序为错误传播→取消→原子写→路径约束，避免与其他批共享文件。
- Batch 3（M/L）：`crates/db/src/{executor.rs,manager.rs,sqlite/connection.rs,mysql/connection.rs,postgresql/connection.rs}` 与对应测试。基线内置主路径确为 SQLite/MySQL/PostgreSQL 三类，其他数据库插件不在“三驱动”语义内。
- Batch 4（L）：`crates/ssh/src/{session_manager.rs,ssh.rs}`、`crates/terminal_view/src/ssh_form_window.rs`、`crates/db/src/ssh_tunnel.rs`、`crates/redis_view/src/connection.rs`、`crates/port_forwarding/src/runtime.rs`。`db/ssh_tunnel` 与 Batch 3 不同文件；若交叉则先 3 后 4。
- Batch 5（M/L）：`main/src/update/*`、`main/src/remote_desktop_install/*`、`crates/remote_desktop_view/src/{view.rs,remote_desktop_form.rs}` 及设置持久化文件。签名密钥运维不影响强制 SHA 批先落地。
- Batch 6（L）：`crates/core/src/{crypto.rs,cloud_sync/{service.rs,blob_vault_driver.rs,sync_server.rs}}`、`sync_server/web/src/utils/syncCrypto.ts`、共同 fixtures、`sync_server/server/src/{services/auth.ts,db/database.ts,http/routes/auth.ts}`、`main/src/auth.rs`。`main/auth.rs` 与 Batch 1 共享，必须先 1 后 6；回滚顺序相反。
- Batch 7（M/L）：`sync_server/server/src/{db/database.ts,services/auth.ts,http/{routes/sync.ts,plugins/auth.ts},utils/crypto.ts}`、`sync_server/web/src/services/api.ts`、`crates/core/src/{cloud_sync/sync_server.rs,storage/connection.rs,ai_chat/panel.rs}`、`main/src/home_tab.rs`。与 Batch 6 的同步/认证文件串行，必须 6→7，回滚 7→6。
- Batch 8（M/L）：`crates/terminal/src/{terminal.rs,local_pty_client.rs}`、`main/src/omnihub_app/*`、`crates/core/src/{tab_persistence.rs,ai_chat/{panel.rs,rendering.rs,stream.rs}}`、`crates/db_view/src/table_data/results_delegate.rs`、`crates/ui/src/theme/registry.rs`。与 Batch 7 的 AI 文件串行，顺序 7→8；终端恢复仅在网格 API 允许时保证尾部访问，否则记录等价实现。
- Batch 9（S/M）：`.github/dependabot.yml`、锁文件、本次触及模块、README 与 `docs/Usage/*`。依赖升级在功能批稳定后单独执行，避免与源码修复混杂。

每批回滚使用该批 after.patch 的反向补丁；共享文件严格按 8→7→6→1、4→3、其余相反批次顺序。任何跨批写冲突都由主代理串行整合，不允许并行 worker 同写。

补充强制测试：迁移幂等重跑、备份保留/恢复/空间不足；SFTP 三平台门控 rename/symlink；签名 version/target/expiry/replay/missing-SHA 负例及日志原因；改密吊销数、其他设备 401；分页同时间戳边界、空页/末页、配额响应；较小用户 LIMIT；迁移/unknown-host/同步拒绝的结构化日志断言。`sync_server` CI 明确执行其 workspace 的 check/test/build 与 production audit。

## 4. 用户可见行为变更

- 非交互 SSH 未知主机不再自动信任，需要显式确认指纹。
- PostgreSQL 证书验证失败不再自动退回明文连接。
- 更新与 Provider 缺少完整性校验时不再安装。
- 远程桌面自动剪贴板同步默认关闭，可按会话/设置开启。
- 新版同步格式需要按迁移向导处理旧明文包；旧客户端会收到明确版本错误。
- 非 loopback HTTP 同步先告警，严格模式拒绝；远程剪贴板和 TLS 变更写入发布说明。

## 5. 总体验收与可观测性

- P0/P1 均有故障注入或确定性竞态测试，不能只靠现有绿测。
- `cargo fmt --check`、受影响 crate tests、`cargo check --workspace`；`sync_server` check/test/build/audit。
- 迁移版本/结果、校验失败原因、unknown-host 指纹/决策、会话吊销数、同步格式拒绝均有结构化日志，且不包含秘密或 SQL 字面量。
- 性能验收使用固定数据集和资源指标，不虚构百分比；GUI、真实恶意服务和三平台手工验证未执行时单独列出。
- 最终 `git status`、`git diff --check`、依赖与秘密扫描、External Review MCP；更新任务状态并归档，未获明确指令不提交。

## 6. External Review Opinion

- Requirement Round 1/10：NEEDS_CHANGES。已补回滚、迁移并发、协议兼容、fail-closed 顺序、行上限语义、可观测性与止损规则。
- Requirement Round 2/10：APPROVED。
- Plan Round 1/10：NEEDS_CHANGES。已补逐批 S/M/L、文件归属、跨批串行/回滚顺序、必须完成集与负向测试矩阵。
- Plan Round 2/10：APPROVED。
- Code（Batch 6）Round 1/10：NEEDS_CHANGES。5 项 risks：①非 legacy 下载错误折叠为"云端无数据"→ 本地静默覆盖不可读云端 bundle；②sequence 未参照云端值（cloud_ts < local 分支）→ 其他设备回放拒绝脑裂；③迁移重加密上传 apply 前旧快照；④strict_https 开启不回溯校验已存 URL（P2）；⑤`*.localhost` 回环放行可被解析环境滥用（P2）。另 13 项 P3/P4 记录。
- Code（Batch 6）Round 2/10：APPROVED。全部 5 项 risks 修复并配 3 个新负向/回归测试（解密失败不上传、sequence 不回退、迁移上传 apply 后状态）；非阻塞跟进项：not-found 字符串嗅探改结构化变体（vault 层）、空 blob 永久抑制缺"重置云端"出口、KV 写失败下序列号回退（仅 KV 损坏环境）、运行时 strict 拦截（有意不做，记录为后续选项）。

## 7. 执行进度

更新时间：2026-12-05（主代理）

### ✅ Batch 0：工程护栏先行（完成）

- [x] 0.1 六 crate（core/db/ipc/terminal/terminal_view/assets）已追加 `[lints] workspace=true`。
- [x] 0.2 `check_clippy_diff.py` 升级：基线改三段格式 `path:code:line`（旧两段格式整行忽略）；`load_baseline` 先按首冒号切路径、再按末冒号切行号（规避 `clippy::` 双冒号歧义，已由 fixture 测试捕获并修复）；差异范围改为 merge-base 对工作树，未提交改动同样受门禁覆盖；豁免名单统一归一为 `clippy::` 前缀。新增 `scripts/test_check_clippy_diff.py`（9 项 fixture 测试，可独立/pytest 运行），已加入 CI 门禁步骤。基线重生成 1448 条。
- [x] 0.3 `sync_server` 测试脚本 `src/**/*.test.ts` 全量覆盖（5 文件 15 测试）；CI 新增 `sync-server-ci` job（npm ci/check/test/build/audit）。
- 验证：fixture 9/9 OK；`CLIPPY_DIFF_BASE=a5f0793…` 端到端门禁 OK；sync_server 15/15 通过。

### ✅ Batch 1：迁移与本地持久化（完成，含 1.4）

- [x] 1.1 `run_migrations` 改 `&mut Connection` + `BEGIN IMMEDIATE`（SQL 与版本同事务）；`repair_certificate_params_backfill` 前向修复。
- [x] 1.2 Node 迁移 better-sqlite3 immediate transaction。
- [x] 1.3 前向修复落地；`20260510000001_ssh_key_content.sql` 刻意未注册（其 SQL 只复制路径字符串，语义错误）——**有界遗留**：私钥内容迁移需应用层实现，见 8. 有界遗留清单。
- [x] 1.4 迁移前一致性备份（External Review 2 轮，批准合入）：`run_migrations_with_backup`——备份先于一切写入（含 `_migrations` 建表与证书修复）；SQLite 在线备份 API + temp 文件 fsync + 原子 rename + 目录 fsync；磁盘空间预检（库大小×1.1+10MiB，查询失败降级为警告）；空库跳过备份；prune 在迁移全部成功后执行并回收孤儿 `.db.tmp`；**逐列 `add_columns` 补列**（修复全新库完整迁移链在 duplicate column 处失败的真实缺陷，覆盖全无/全有/半有三态）；3 个补列迁移 SQL 文件移除无条件 ALTER；版本唯一性测试。11 项迁移测试全绿，one-core 全量 256 项通过。恢复注意事项注释已入代码，Batch 9 需补全文档。
- [x] 1.5 `secure_file.rs` 原子写 + 0600 + 权限收紧（auth.rs/app_settings.rs 已切换）。
- 追踪项（审查建议落档）：① baseline stamping（新增迁移必须幂等或走 add_columns 的编写约束）；② 启动早期无并发写入不变量锚定；③ 恢复文档补全（Batch 9）；④ 备份耗时超阈值告警（可选）。
- Batch 2：SFTP 两条流水线 `Result<Vec<u8>,String>` 错误传播 + producer 终止 + 最终字节数校验；`AtomicDownloadTarget` 同目录临时文件 + flush/sync + 原子 rename + 失败清理；`is_safe_local_child_name` 组件级路径校验 + 单测 + 下载入口/递归路径接入。2.2 固定 worker 重构未做（采用最小正确改造）。
- Batch 3：三驱动流式事务 receiver 关闭即 ROLLBACK、commit/rollback 错误传播（含回归测试）；PostgreSQL `is_certificate_verification_error` 阻断明文重连（测试同步改名）。3.3/3.4 已由 2026-12-07 T3 下沉游标并限制物化；PG 继续 drain 保留晚到错误。
- Batch 4：4.1 四处 `auto_learn_unknown_hosts: false` 完成。4.2/4.3 SessionPool 状态机重写完成（watch 共享结果 + generation 迟到保护 + P0 接管修复，External Review APPROVED）。
- Batch 5：5.1 更新缺 SHA256 fail-closed（GitHub 与自定义渠道）+ `github_dialog_requires_sha256` 测试；locale 文案改阻止语义。5.2 已由 2026-12-07 T5 实现 Ed25519 清单、编译期信任根和发布工具，生产公钥部署仍待运维；5.3 远程桌面剪贴板偏好完成（默认 false + 双向门控 + 设置页 + 三语文案）。

### 2026-12-07 接续状态

- Batch 7/8：已由新计划 T1–T4 实施分页/配额、后台 I/O、有界池、共享行快照、终端尾行读取和主题去抖，最终验证见新交付报告。
- Batch 9：由 T6 接续依赖、文档和门禁；保留历史 clippy 基线，仅修新增告警，不用整体重生成掩盖本次问题。

### ✅ Batch 6：同步协议与账号安全（完成，External Review 2 轮通过）

- [x] 6.1 Bundle AEAD（`bundle_aead.rs` 新模块，301 行）：`OMNIHUB_SYNC_BUNDLE:V2:` + base64(nonce‖AES-256-GCM)；密钥 `derive_sync_bundle_key`（共享 V3 派生缓存）；AAD 绑定 `omnihub.sync-bundle.v2‖owner_id‖bundle_key`；`BundleMeta.sequence` 单调序列 + KV 持久化 last_seen 水位（`cloud_sync.bundle_seq:{key}`，只增不减）；legacy 明文检测 → 未开迁移开关返回 `LegacyPlaintextBundle` 且抑制上传。
- [x] 6.2 `setup_master_key` 统一 V3 verifier（key_version=3，服务端透传兼容）；web `syncCrypto.ts` 支持 V2/V3——版本分发基于 base64 解码后前 3 字节（关键协议细节：前缀不在 base64 文本开头）；未知版本结构化抛错。
- [x] 6.3 共享 fixtures `sync_server/fixtures/sync_bundle_aead.json`：Rust `include_str!` 驱动测试（8+6 项）+ web vitest 13 项（含 web 解密 Rust 加密信封互操作、V3/V1 verifier 向量）；web 侧接入 vitest（`npm test`，node 环境）。
- [x] 6.5 `validate_base_url_security`（Ok/InsecureHttpWarning/Rejected；回环 HTTP 放行）+ 设置层接线（Rejected 不保存、全局反馈槽呈现）；`sync_strict_https`/`sync_allow_legacy_bundle_migration` 设置项（默认 false）+ 三语文案；engine 两处构造接线迁移开关。
- [x] External Review Round 1 NEEDS_CHANGES → 修复 3 项 P1（下载错误一律抑制上传；水位在下载解析成功即推进，上传序列号恒大于云端；迁移上传 apply 后重建 bundle）+ 2 项 P2（strict_https toggle-on 回溯校验已存 URL 并反馈；回环判定收紧为精确 `localhost` + IP 字面量 + IPv4-mapped）+ P3（水位解析告警、not-found 改 `Ok(None)` 消除首同步伪错误、master key 提出候选循环、迁移开关 visible_when 收窄 gist/webdav）。新增 3 个负向/回归测试。
- 验证：one-core 278 项（+3）、main 117 项、blob_vault_driver 9 项、web vitest 13 项、server node 15 项、`npm run check`、`cargo fmt`、双 crate clippy 差异门禁全绿。
- 跟进项（审查建议落档，非阻塞）：① vault 层 not-found 改结构化变体（消除 `"404"` 子串误判风险）；② 空/损坏 blob 永久抑制上传缺"重置云端"用户出口；③ KV 写失败环境序列号可能回退（仅 KV 损坏可触发）；④ 运行时 strict HTTPS 拦截（有意不做，配置期强制 + 反馈已足够当前威胁模型）。


## 2026-12-07 后续实施接续

Batch 7/8/9 与发布签名能力由 [PROJECT_OPTIMIZATION_20261207_PLAN.md](PROJECT_OPTIMIZATION_20261207_PLAN.md) 接续。该计划记录当前实现、独立审查修正、验证与明确延期项；本文件早期勾选状态不作为最新完成度依据。真实服务器/三平台GUI/生产签名根部署仍需对应环境验收。
