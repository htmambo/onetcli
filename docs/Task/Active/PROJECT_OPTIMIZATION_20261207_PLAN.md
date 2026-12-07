# 项目性能、安全与资源治理实施计划

> 执行：使用 subagent-driven-development 分任务实施；行为变更先失败测试再实现，独立审查后交付。用户于 2026-12-07 授权方案后全自动实施，并在验收后明确授权分批提交、推送所有变更；不部署。

**Goal:** 消除审计确认的主线程阻塞、无界资源、日志泄露与发布信任缺口，并形成可复测基线。
**Architecture:** 保持现有 Rust/GPUI 与 Fastify/SQLite 架构，后台工作线程承载同步 I/O；资源限制下沉共享边界；同步通过显式分页协商兼容旧端。
**Tech Stack:** Rust 2024、GPUI、rusqlite、tokio-postgres、TypeScript、Fastify、Vue。
**Spec:** 本文设计与验收约束；来源为当前会话审计及 `PROJECT_AUDIT_REMEDIATION_PLAN.md`。
**Baseline:** `118beae3`；当前分支 `refactor/remove-external-db-drivers`，开始时工作区干净。

**Status:** T1–T6 代码实施、独立审查整改及自动验证完成；部署和实机采样单列跟踪。最终证据见 [交付报告](PROJECT_OPTIMIZATION_20261207_REPORT.md)。

## 设计与全局约束

- 方案比较：全量架构重写回归范围过大；仅调参数无法消除阻塞与物化；选择边界有界化和调用链局部收敛。
- 继续在用户当前分支工作；独立文件责任区防止冲突。按后续明确授权创建七批功能提交并推送原跟踪分支，不重写已有历史。
- 不访问真实用户库/凭证，不连接生产服务；测试全部临时目录。真实发布密钥不生成到仓库。
- 同步分页 opt-in：`limit` + 不透明 cursor，返回 `data` + `nextCursor`；旧请求保持数组协议但超过安全上限明确报错，不能静默遗漏。
- 默认页长 100、最大 500；累计条数 10000、用户密文字节 100 MiB、单项 512 KiB；可通过服务配置覆盖。配额更新与写入同事务，已有超额数据可读/删/缩减。
- 有界池默认总上限 4；全局存储为UI线程保留1条，后台最多3条、借用最长5秒；等待发生于后台，失败必须显式上报；事务连接归还前清理状态。
- 查询上限仍保留用户更小 LIMIT 与无界导出语义；行上限下沉游标，不把 truncate 当作读取上限。
- 已完成消息缓存以稳定身份/版本复用；流式内容与历史缓存隔离。禁止降低加密、TLS、SSH、事务安全。
- 新 helper 聚焦职责，避免整体搬迁巨文件；只拆与本次变更直接相关的逻辑。
- 真实服务器吞吐、三平台 GUI、生产签名密钥与公证属于实机验收，报告不能冒充已完成。

## 工作分解与验证

每项循环：写下列行为测试 → 执行并记录预期失败 → 最小实现 → 同测试通过 → 相关 crate/服务验证 → 独立复审。日志保存 `target/tmp/optimization-20261207/`。

### T1 同步服务资源与代理边界
Files: `sync_server/server/src/{config/env.ts,db/database.ts,http/app.ts,http/routes/sync.ts,http/routes/auth.ts,services/auth.ts}`；新增分页/配额 helper 与测试；`sync_server/web/src/services/api.ts`、`crates/core/src/cloud_sync/sync_server.rs`。
- [x] 稳定 `(updated_at,id)` 游标，边界含同时间戳、删除项、空页、末页及非法 cursor；新客户端循环收集且拒绝重复 cursor。
- [x] 事务内统计配额并写入；超单项/用户配额 413，访问频率 429；覆盖新增、覆盖、缩减、并发以及旧客户端超上限明确失败。
- [x] 会话清理按时间窗执行，last_used 最多每分钟写一次；撤销/过期每次仍立即拒绝。
- [x] 可信代理显式网段配置；IP+账号双维度限流，测试可信代理不同真实 IP 不误伤、伪造头不绕过。
- [x] `npm test --workspace server`、`npm run check`、Web 测试、`cargo check -p one-core`；更新服务 README 配置、部署与升级次序。
示例验收：`assert.equal(page.data.length, 2); assert.ok(page.nextCursor);`；两页相同时间戳 ID 无重复遗漏。

### T2 本地存储与 AI 后台执行
Files: `crates/core/src/storage/connection.rs`、新池测试；`crates/core/src/ai_chat/{panel.rs,services.rs,engine.rs,rendering.rs,types.rs}`。
- [x] 连接池总量/空闲上限、等待超时与唤醒；锁外建连接，失败归还预留计数，未结束事务回滚。
- [x] AI history/rename/delete/insert/repository 同步操作下沉 `smol::unblock`，避免 `cx.spawn` 内阻塞；过期加载结果不得覆盖新会话。
- [x] 历史首次只载最近 100 条，提供前页加载；历史给模型仍按原有 history_count，保持工具消息协议。
- [x] 流式使用 delta、批次刷新；消息解析缓存不重复扫描已完成全文，不让流式版本充满历史 LRU。
- [x] 池并发上限/超时/复用/写锁隔离，历史竞态、delta 一致性与缓存失效测试；`cargo test -p one-core --lib`。
示例验收：并发 12 次借用 `peak_active <= 4`，失败/取消后 `active == 0`，已完成消息第二次渲染不重新 digest/parse。

### T3 数据库结果与敏感日志
Files: `crates/db/src/{postgresql/connection.rs,mysql/connection.rs,sqlite/connection.rs}`、`crates/db_view/src/table_data/results_delegate.rs`、`main/src/omnihub_app/logging.rs`。
- [x] PostgreSQL query_raw 最多转换/保留 N 行，继续 drain 捕获晚到错误；保留列元信息、事务与取消语义；不保证网络 N+1 行，查询与导出区分。
- [x] 只读结果不建深拷贝；编辑转态/撤销/保存仍保留正确原值，优先共享行快照与按需写时复制。
- [x] 错误日志去除 SQL 原文、错误字面量；UI 错误保持诊断信息。集中记录错误类别、查询指纹、数据库种类。
- [x] 日志轮转设置总量/保留上限，旧文件权限收紧；用含假令牌的失败查询断言日志无原文。
- [x] `cargo test -p db --lib`、`cargo test -p db_view --lib`、main 日志测试；需要真实 PostgreSQL 的验证记录环境条件。
示例验收：`assert_eq!(rows.len(), limit); assert!(truncated);`，只读加载不复制所有单元格，转编辑后 revert 恢复旧值。

### T4 终端、主题与启动快照
Files: `crates/terminal/src/terminal.rs`、`crates/terminal_view/src/view.rs`、`main/src/omnihub_app/mod.rs`、`crates/ui/src/theme/registry.rs`、`main/src/main.rs`。
- [x] 从尾部读取所需有效行，保留现有 wrap/filter/宽字符语义及 from_line；为访问量建立确定性断言。
- [x] 已评估 generation 缓存并暂缓：现有 Wakeup 不能可靠代表 grid 变更；采用尾部有界读取，可靠失效源列为后续架构项，避免错误缓存。
- [x] 主题 watcher 150ms 防抖、过滤后缀、后台读/解析、未变化不触发全局更新。
- [x] 添加启动关键阶段耗时埋点；保持迁移完成前不开放存储业务；仅在证据确认后调整启动架构。
- [x] `cargo test -p terminal --lib`、`cargo test -p terminal_view --lib`、theme 测试与 `cargo check -p main`。
示例验收：10 万行历史采集 200 行不扫描全部；突发 100 个主题事件最终仅应用同一份最新解析结果。

### T5 更新真实性、后台校验与资源上限
Files: `main/src/update/{download.rs,dialog.rs,github_release.rs,custom_api.rs,mod.rs}`、`main/src/remote_desktop_install/*`、新签名模块、发布签名脚本/文档。
- [x] SHA256 固定缓冲区流式计算并在后台执行；元数据/下载明确大小上限；错哈希保留 fail-closed。
- [x] Ed25519 签名清单绑定 hash/目标/版本/有效期；编译期或受控配置真实信任公钥，无密钥时保持 SHA 模式并在部署文档明确保证边界。
- [x] 配置信任密钥即强制签名，缺签/错签/旧版本/错误目标/过期一律拒绝；Provider 复用验证逻辑。
- [x] 发布脚本只消费外部密钥，输出 manifest/signature；测试用临时测试密钥，不提交生产密钥。
- [x] 当前二进制测试目标已包含于最终 workspace：main 148项通过，覆盖 update/provider、签名负向矩阵和分块校验。

### T6 工程护栏、基线与文档
Files: `.github/dependabot.yml`、`scripts/check-file-lines.sh`、性能基线脚本、`docs/Task/Active/PROJECT_AUDIT_REMEDIATION_PLAN.md`、项目级 `AGENTS.md`。
- [x] Dependabot 覆盖 Cargo、sync_server/docs npm 和 Actions，按生态分组，限制每周 PR 数。
- [x] Bash 3.2 可执行行数门禁，CI 文件上限与等号语义一致；新增脚本自测/CI。
- [x] 可重复性能场景及机器可读输出：池并发/等待、终端快照访问量、同步分页体积；记录启动日志采样与 RSS/p95 操作方式。
- [x] 更新历史计划中过时状态、配置/协议/签名部署说明，沉淀本次验证经验。
- [x] 定向检查后全量 `cargo test --workspace`、`cargo fmt --check`、差异 clippy；Node check/test/build；git diff --check。

## 依赖与回滚

T1、T2、T3、T4、T5 各有独立文件区；T2/T4 的主线程行为都依赖 T2 的有界后台约束。T6 收口所有批次。跨批共享文件由主代理串行整合。
每批保存文件清单和 `git diff --binary` 到 target/tmp；不执行 destructive reset。回滚按 T6→T5→T4→T3→T2→T1，协议恢复先客户端后服务端；配额配置可临时调大但不可静默裁剪数据。
签名严格模式只在发布端和客户端信任根都配置完成后启用；密钥轮换采用多公钥过渡。

## 验收与进度记录

- [x] 基线工作区干净，HEAD 118beae3，审计结果复核。
- [x] 完整方案/边界/顺序/验证/回滚已制定；用户明确全自动授权。
- [x] T1 同步服务
- [x] T2 存储与 AI
- [x] T3 查询与日志
- [x] T4 终端与主题
- [x] T5 更新信任
- [x] T6 工程与最终验证
- [x] 独立审查：每批+最终；修复后再验证。

Ruling: 延续当前干净功能分支，不创建新的 worktree — 用户工作区交付最直接且未与其他改动冲突 — 需严格分配并发文件责任。
Ruling: 实现签名能力但不自造生产信任根 — 用户未提供发布密钥且本地生成不能证明发布者身份 — 最终明确部署前置。
Ruling: 启动先加入分阶段观测、消除已确认阻塞点 — 无 GUI 基线不盲目重写整个 bootstrap — 实机数据可进一步定位冷启动瓶颈。

## 2026-12-07 实施与复审记录

- T1：实现分页/409有界重启、4 MiB完整JSON记录页预算、立即事务配额、修订号/计数触发器、索引、代理与双维限流。最终服务端26项、Web16项通过，含旧metadata、内部错误隔离和多进程配额竞争。
- T2：有界池、AI后台/历史分页/delta/缓存及提供商设置后台化完成；取消重发、克隆缓存、完成排序与导航后保存失败均已修复并补回归。全局池保留一条UI连接，避免后台饱和新增5s界面等待；遗留同步SQLite查询本身仍可能等待写锁。
- T3：PG流式转换只保留上限行，截断后继续drain以捕获晚到错误，**不保证服务端/网络仅N+1行**；现有可重写SQL继续自动LIMIT。共享行快照、SQL日志脱敏、轮转/0600已实施。
- T4：终端100001行历史取200行，访问量100001→200；全terminal 102测试通过。主题后台读取/150ms去抖/相同配置抑制刷新，七阶段启动计时。
- T5：固定缓冲后台hash、包/元数据上限、编译期公钥签名sidecar、安装时有效期复验、provider复用、外部私钥发布脚本已实施。无生产公钥默认兼容SHA模式。
- T6：Dependabot覆盖四生态配置、Bash3.2可用文件门禁与边界自测、重复命令JSON基线脚本已实施；Node高危/严重漏洞已在兼容版本范围内修复，esbuild低危受tsx版本范围限制保留说明。
- 前期全量验证发现的测试夹具、AI缓存及临时目录权限问题均已修复；最终完整工作区1986项通过、0失败、7项按原有标记忽略。

Ruling: 不实现基于Wakeup的终端generation缓存：grid可在事件消费前变化，缓存会返回过期恢复文本；保留尾部读取并将可靠失效源作为后续架构项。
Ruling: PostgreSQL有上限结果继续drain，不提前丢弃RowStream，确保晚到服务端错误与事务失败仍可见；只对保留/转换内存界作保证。
Ruling: 不强制覆盖tsx的esbuild跨minor依赖范围；剩余漏洞仅开发服务器Windows场景，生产审计单独验证。

## 最终收口进度

- 已修复独立审查发现的 UI 连接失效、AI 完成顺序／保存失败提示、私有目录和排队后有效期检查；各自有回归测试，最后 AI P2 已由原审查者确认关闭。
- T1 server 26/26、Web 16/16、Node check/build 已通过，生产依赖 audit 0；含开发依赖剩余1项低危，详见报告。
- 日志隐私过滤已用真实 LogTracer 桥接测试 red→green，并覆盖 sqlparser 与表格筛选日志。
- TempDir 改为创建时显式 0700，权限及释放清理测试通过。
- 最终 `cargo test --workspace --no-fail-fast` 退出0：1986 passed、0 failed、7 ignored；Clippy编译及差异门禁通过，新文件无诊断；fmt、diff与行数门禁通过。
- 本轮本地实施无待办；发布信任根配置、GUI／数据库实机采样、三平台安装验收及已明确的遗留边界见交付报告。Git 交付按用户后续授权分批执行，未部署。

性能采样方法见 [OPTIMIZATION_MEASUREMENT_20261207.md](OPTIMIZATION_MEASUREMENT_20261207.md)；发布签名部署见 [RELEASE_TRUST_20261207.md](RELEASE_TRUST_20261207.md)。
